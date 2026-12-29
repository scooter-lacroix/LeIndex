//! On-disk trigram index. Project storage uses `textindex/index-unix.bin`
//! on Unix and retains `textindex/index.bin` on other platforms.
//!
//! Layout (little endian, every section 8-byte aligned):
//!
//! ```text
//! header   96 B   magic "LETXIDX1", version, flags, counts, section offsets
//! files    56 B * file_count   path, size, mtime_ns, ctime_ns, ino,
//!                              symbol range, flags
//! paths    string pool
//! syms     16 B * total        start, end, name_off, kind|name_len
//! names    string pool
//! tri      16 B * tri_count    trigram, post_off, post_bytes, doc_count (sorted)
//! post     varint-delta file-id lists
//! trailer  8 B    "LETXEND1"
//! ```
//!
//! The file is written to a temporary name and renamed into place, so a reader
//! never observes a partial index. Postings are read straight from the
//! memory map; nothing is deserialized at open.

use super::trigram::Trigram;
use memmap2::Mmap;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAGIC: &[u8; 8] = b"LETXIDX1";
const TRAILER: &[u8; 8] = b"LETXEND1";
// v2: the file table records ctime/ino alongside size/mtime. v1 freshness
// missed same-size edits that preserve mtime (metadata-preserving copies,
// coarse-resolution filesystems) — the stale trigram plan then excluded the
// edited file from the scan forever. Old v1 files fail this check on open and
// are transparently rebuilt by the caller.
// v3: ctime recorded at NANOSECOND resolution. Second-granular ctime missed
// an in-place same-length edit whose mtime was restored within the same
// clock second (only ctime_nsec moved), which the stale plan excluded
// forever. v2 files fail the version check and rebuild transparently.
// v4: Windows identity switched from creation time (which does not advance
// on an in-place write) to the NTFS change time + file index (#88), so a
// same-length mtime-restored edit is detected on Windows too. v3 files fail
// the version check and rebuild transparently.
// v5 (Unix only): ctime includes epoch seconds as well as nanoseconds, so
// equal fractional times in different seconds do not compare equal. Unix
// rebuilds once into a distinct path rather than trusting v4, treating every
// file as dirty, or overwriting a native Windows index in a shared project.
#[derive(Clone, Copy)]
pub(crate) enum TextIndexFormat {
    LegacyV4,
    UnixV5,
}

impl TextIndexFormat {
    pub(crate) const NATIVE: Self = if cfg!(unix) {
        Self::UnixV5
    } else {
        Self::LegacyV4
    };

    pub(crate) fn path(self, storage: &Path) -> PathBuf {
        storage.join("textindex").join(match self {
            Self::LegacyV4 => "index.bin",
            Self::UnixV5 => "index-unix.bin",
        })
    }

    pub(crate) const fn version(self) -> u32 {
        match self {
            Self::LegacyV4 => 4,
            Self::UnixV5 => 5,
        }
    }
}

const HEADER_LEN: usize = 96;
const FILE_ENTRY: usize = 56;
const SYM_ENTRY: usize = 16;
const TRI_ENTRY: usize = 16;

/// The file has NUL bytes in its head: never searched.
pub const FLAG_BINARY: u32 = 1;
/// Too large to trigram-index: always scanned directly.
pub const FLAG_ALWAYS_SCAN: u32 = 2;

/// Symbol kinds stored as one byte.
pub const KINDS: [&str; 13] = [
    "function",
    "method",
    "class",
    "struct",
    "enum",
    "trait",
    "interface",
    "module",
    "variable",
    "constant",
    "type",
    "impl",
    "other",
];

/// Map a PDG/SQLite node-type string to a stored kind code.
pub fn kind_code(kind: &str) -> u8 {
    let lowered = kind.to_ascii_lowercase();
    KINDS
        .iter()
        .position(|k| lowered.contains(k))
        .unwrap_or(KINDS.len() - 1) as u8
}

/// A named byte range inside one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolSpan {
    /// Start byte offset.
    pub start: u32,
    /// End byte offset (exclusive).
    pub end: u32,
    /// Kind code (see [`KINDS`]).
    pub kind: u8,
    /// Symbol name.
    pub name: String,
}

/// One file's data at build time.
#[derive(Debug, Clone)]
pub struct FileInput {
    /// Path relative to the index root, forward slashes.
    pub rel_path: String,
    /// Size in bytes when indexed.
    pub size: u64,
    /// Modification time (ns since epoch) when indexed.
    pub mtime_ns: i64,
    /// Write-sensitive change time (ns since the Unix epoch on Unix and
    /// Windows); 0 where unavailable. This helps detect same-size changes
    /// when mtime and inode or file index do not change.
    pub ctime_ns: i64,
    /// Inode number (Unix) or file index (Windows); 0 elsewhere. Helps
    /// detect replacement even when timestamps are preserved.
    pub ino: u64,
    /// [`FLAG_BINARY`] / [`FLAG_ALWAYS_SCAN`].
    pub flags: u32,
    /// Distinct, sorted trigrams (empty for flagged files).
    pub trigrams: Vec<Trigram>,
    /// Symbol spans, any order.
    pub symbols: Vec<SymbolSpan>,
}

fn push_varint(out: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> Option<u32> {
    let mut value = 0u32;
    let mut shift = 0;
    loop {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        value |= u32::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift > 28 {
            return None;
        }
    }
}

fn align8(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(8) {
        buf.push(0);
    }
}

// An uppercase DOS 8.3 name does not gain a different short-name alias on
// Windows filesystems. Keep this namespace within the selected output directory.
const STAGING_PREFIX: &str = "LX";
const STAGING_SUFFIX: &str = ".LTX";
const STAGING_NUMBER_MASK: u32 = 0x00ff_ffff;

fn staging_name(pid: u32, sequence: u64) -> String {
    let number = pid.wrapping_mul(0x9e37_79b9).wrapping_add(sequence as u32) & STAGING_NUMBER_MASK;
    format!("{STAGING_PREFIX}{number:06X}{STAGING_SUFFIX}")
}

struct ProjectStage {
    dir: PathBuf,
    file: PathBuf,
    owns_file: bool,
}

impl Drop for ProjectStage {
    fn drop(&mut self) {
        if self.owns_file {
            let _ = std::fs::remove_file(&self.file);
        }
        let _ = std::fs::remove_dir(&self.dir);
    }
}

/// Early output reservation only for the two fixed project index filenames.
/// Drop the open file before cleaning its stage, including an unstarted build.
pub(crate) struct ProjectIndexOutput {
    file: File,
    stage: ProjectStage,
    destination: PathBuf,
    format: TextIndexFormat,
    reservation_elapsed: Duration,
}

impl ProjectIndexOutput {
    pub(crate) fn reserve(storage: &Path) -> io::Result<Self> {
        Self::reserve_for_format(storage, TextIndexFormat::NATIVE)
    }

    fn reserve_for_format(storage: &Path, format: TextIndexFormat) -> io::Result<Self> {
        static BUILD_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self::reserve_with_sequence(storage, format, &BUILD_SEQ)
    }

    fn reserve_with_sequence(
        storage: &Path,
        format: TextIndexFormat,
        sequence: &std::sync::atomic::AtomicU64,
    ) -> io::Result<Self> {
        let started = Instant::now();
        let path = format.path(storage);
        let parent = path.parent().expect("fixed project text index directory");
        std::fs::create_dir_all(parent)?;
        let parent = parent.canonicalize()?;
        let destination = parent.join(path.file_name().expect("fixed project text index filename"));
        let builder = DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };

        let pid = std::process::id();
        let seq = sequence.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // A stage is an exclusive directory, not a peer's prospective final
        // file. A file writer targeting its basename cannot rename through it.
        // Probe each name at most once, even if other writers advance the seq.
        for offset in 0..=STAGING_NUMBER_MASK {
            let dir = parent.join(staging_name(pid, seq.wrapping_add(u64::from(offset))));
            match builder.create(&dir) {
                Ok(()) => {
                    let mut stage = ProjectStage {
                        file: dir.join("pending.bin"),
                        dir,
                        owns_file: false,
                    };
                    let file = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&stage.file)?;
                    stage.owns_file = true;
                    return Ok(Self {
                        file,
                        stage,
                        destination,
                        format,
                        reservation_elapsed: started.elapsed(),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "no available text index staging directory",
        ))
    }

    pub(crate) fn reservation_elapsed(&self) -> Duration {
        self.reservation_elapsed
    }

    /// Do not admit in-progress staging directories when custom project
    /// storage lives under the search root outside ignored .leindex folders.
    pub(crate) fn input_filter(&self, root: &Path) -> impl Fn(&str, bool) -> bool {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let output_dir = self
            .destination
            .parent()
            .and_then(|parent| parent.strip_prefix(root).ok())
            .and_then(Path::to_str)
            .map(|dir| {
                if cfg!(windows) {
                    dir.replace('\\', "/")
                } else {
                    dir.to_owned()
                }
            })
            .filter(|dir| !dir.split('/').any(|part| part == ".leindex"));
        move |relative, is_dir| {
            let Some(output_dir) = &output_dir else {
                return true;
            };
            let name = if output_dir.is_empty() {
                relative
            } else {
                let Some(name) = relative
                    .strip_prefix(output_dir)
                    .and_then(|rest| rest.strip_prefix('/'))
                else {
                    return true;
                };
                name
            };
            if let Some((dir, _)) = name.split_once('/') {
                !is_staging_name(dir)
            } else {
                !is_dir || !is_staging_name(name)
            }
        }
    }

    pub(crate) fn publish_index(
        self,
        files: &[FileInput],
        has_symbols: bool,
    ) -> io::Result<TextIndex> {
        let body = encode_index(files, has_symbols, self.format);
        let Self {
            mut file,
            mut stage,
            destination,
            format,
            reservation_elapsed: _,
        } = self;
        let result = file.write_all(&body).and_then(|()| file.sync_all());
        drop(file);
        result?;
        // The stage is a newly created child of the destination directory,
        // so this moves only our complete file within the same filesystem.
        std::fs::rename(&stage.file, &destination)?;
        stage.owns_file = false;
        TextIndex::open_for_format(&destination, format)
    }
}

fn is_staging_name(name: &str) -> bool {
    name.len() == 12
        && name
            .get(..2)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(STAGING_PREFIX))
        && name
            .get(2..8)
            .is_some_and(|number| number.bytes().all(|digit| digit.is_ascii_hexdigit()))
        && name
            .get(8..)
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(STAGING_SUFFIX))
}

/// Serialize `files` (already in final id order) to `path` atomically.
pub fn write_index(path: &Path, files: &[FileInput], has_symbols: bool) -> io::Result<()> {
    let body = encode_index(files, has_symbols, TextIndexFormat::NATIVE);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Unique per build: two concurrent in-process sessions (MCP connections
    // sharing one daemon) build the same project's index; a pid-only name
    // made them truncate each other's temp file and publish an interleaved,
    // permanently-invalid index.
    static BUILD_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = BUILD_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp{}.{}", std::process::id(), seq));
    // The temp is removed on every failure path: with unique names a failed
    // build used to leave a full-size orphan index behind (nothing sweeps
    // `index.tmp*`), one multi-megabyte file per interrupted build.
    if let Err(error) = write_index_tmp(&tmp, &body).and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

fn write_index_tmp(tmp: &std::path::Path, body: &[u8]) -> std::io::Result<()> {
    let mut file = File::create(tmp)?;
    file.write_all(body)?;
    file.sync_all()
}

fn encode_index(files: &[FileInput], has_symbols: bool, format: TextIndexFormat) -> Vec<u8> {
    // Postings: trigram -> ascending file ids. Files arrive in id order, so
    // every list is built already sorted.
    let mut postings: HashMap<Trigram, Vec<u32>> = HashMap::new();
    for (id, file) in files.iter().enumerate() {
        for &t in &file.trigrams {
            postings.entry(t).or_default().push(id as u32);
        }
    }
    let mut trigrams: Vec<Trigram> = postings.keys().copied().collect();
    trigrams.sort_unstable();

    let mut paths = Vec::new();
    let mut names = Vec::new();
    let mut file_table = Vec::with_capacity(files.len() * FILE_ENTRY);
    let mut sym_table = Vec::new();
    let mut sym_total = 0u32;
    for file in files {
        let path_off = paths.len() as u32;
        paths.extend_from_slice(file.rel_path.as_bytes());
        let mut spans: Vec<&SymbolSpan> = file.symbols.iter().filter(|s| s.end > s.start).collect();
        spans.sort_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
        file_table.extend_from_slice(&path_off.to_le_bytes());
        file_table.extend_from_slice(&(file.rel_path.len() as u32).to_le_bytes());
        file_table.extend_from_slice(&file.size.to_le_bytes());
        file_table.extend_from_slice(&file.mtime_ns.to_le_bytes());
        file_table.extend_from_slice(&file.ctime_ns.to_le_bytes());
        file_table.extend_from_slice(&file.ino.to_le_bytes());
        file_table.extend_from_slice(&sym_total.to_le_bytes());
        file_table.extend_from_slice(&(spans.len() as u32).to_le_bytes());
        file_table.extend_from_slice(&file.flags.to_le_bytes());
        file_table.extend_from_slice(&0u32.to_le_bytes());
        for span in spans {
            let name_off = names.len() as u32;
            let name = span.name.as_bytes();
            let name = &name[..name.len().min(0xff_ffff)];
            names.extend_from_slice(name);
            sym_table.extend_from_slice(&span.start.to_le_bytes());
            sym_table.extend_from_slice(&span.end.to_le_bytes());
            sym_table.extend_from_slice(&name_off.to_le_bytes());
            let packed = (u32::from(span.kind) << 24) | name.len() as u32;
            sym_table.extend_from_slice(&packed.to_le_bytes());
            sym_total += 1;
        }
    }

    let mut post = Vec::new();
    let mut tri_table = Vec::with_capacity(trigrams.len() * TRI_ENTRY);
    for t in &trigrams {
        let ids = &postings[t];
        let start = post.len() as u32;
        let mut previous = 0u32;
        for (i, id) in ids.iter().enumerate() {
            push_varint(&mut post, if i == 0 { *id } else { id - previous });
            previous = *id;
        }
        tri_table.extend_from_slice(&t.to_le_bytes());
        tri_table.extend_from_slice(&start.to_le_bytes());
        tri_table.extend_from_slice(&(post.len() as u32 - start).to_le_bytes());
        tri_table.extend_from_slice(&(ids.len() as u32).to_le_bytes());
    }

    let mut body = vec![0u8; HEADER_LEN];
    let section = |buf: &mut Vec<u8>, data: &[u8]| -> u64 {
        align8(buf);
        let offset = buf.len() as u64;
        buf.extend_from_slice(data);
        offset
    };
    let off_files = section(&mut body, &file_table);
    let off_paths = section(&mut body, &paths);
    let off_syms = section(&mut body, &sym_table);
    let off_names = section(&mut body, &names);
    let off_tri = section(&mut body, &tri_table);
    let off_post = section(&mut body, &post);
    align8(&mut body);
    body.extend_from_slice(TRAILER);
    let total_len = body.len() as u64;

    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(MAGIC);
    header.extend_from_slice(&format.version().to_le_bytes());
    header.extend_from_slice(&u32::from(has_symbols).to_le_bytes());
    header.extend_from_slice(&(files.len() as u32).to_le_bytes());
    header.extend_from_slice(&(trigrams.len() as u32).to_le_bytes());
    header.extend_from_slice(&u64::from(sym_total).to_le_bytes());
    for value in [
        off_files, off_paths, off_syms, off_names, off_tri, off_post, total_len,
    ] {
        header.extend_from_slice(&value.to_le_bytes());
    }
    header.resize(HEADER_LEN, 0);
    body[..HEADER_LEN].copy_from_slice(&header);

    body
}

/// A file's entry in a loaded index.
#[derive(Debug, Clone, Copy)]
pub struct FileMeta<'a> {
    /// Relative path (forward slashes).
    pub path: &'a str,
    /// Size when indexed.
    pub size: u64,
    /// mtime (ns) when indexed.
    pub mtime_ns: i64,
    /// Change time when indexed; see [`FileInput::ctime_ns`].
    pub ctime_ns: i64,
    /// File identifier when indexed; see [`FileInput::ino`].
    pub ino: u64,
    /// Flag bits.
    pub flags: u32,
    sym_start: u32,
    sym_count: u32,
}

/// A memory-mapped, read-only text index.
pub struct TextIndex {
    map: Mmap,
    file_count: u32,
    tri_count: u32,
    has_symbols: bool,
    off_files: usize,
    off_paths: usize,
    off_syms: usize,
    off_names: usize,
    off_tri: usize,
    off_post: usize,
    by_path: HashMap<String, u32>,
}

impl std::fmt::Debug for TextIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextIndex")
            .field("files", &self.file_count)
            .field("trigrams", &self.tri_count)
            .finish()
    }
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("text index: {message}"))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

struct ParsedHeader {
    file_count: u32,
    tri_count: u32,
    has_symbols: bool,
    off_files: usize,
    off_paths: usize,
    off_syms: usize,
    off_names: usize,
    off_tri: usize,
    off_post: usize,
}

fn parse_offsets(data: &[u8]) -> io::Result<[usize; 7]> {
    let mut offsets = [0usize; 7];
    for (i, slot) in offsets.iter_mut().enumerate() {
        *slot = u64_at(data, 32 + i * 8).ok_or_else(|| bad("truncated"))? as usize;
    }
    Ok(offsets)
}

fn validate_bounds(
    data: &[u8],
    offsets: &[usize; 7],
    file_count: u32,
    tri_count: u32,
) -> io::Result<()> {
    let [
        off_files,
        off_paths,
        off_syms,
        off_names,
        off_tri,
        off_post,
        total_len,
    ] = *offsets;
    if total_len != data.len() || &data[data.len() - 8..] != TRAILER {
        return Err(bad("length or trailer mismatch"));
    }
    if [off_files, off_paths, off_syms, off_names, off_tri, off_post]
        .iter()
        .any(|o| *o > data.len())
        || off_files + file_count as usize * FILE_ENTRY > data.len()
        || off_tri + tri_count as usize * TRI_ENTRY > data.len()
    {
        return Err(bad("section out of bounds"));
    }
    Ok(())
}

fn parse_header(data: &[u8], format: TextIndexFormat) -> io::Result<ParsedHeader> {
    if data.len() < HEADER_LEN + TRAILER.len() || &data[..8] != MAGIC {
        return Err(bad("bad magic"));
    }
    if u32_at(data, 8) != Some(format.version()) {
        return Err(bad("unsupported version"));
    }
    let has_symbols = u32_at(data, 12).ok_or_else(|| bad("truncated"))? & 1 == 1;
    let file_count = u32_at(data, 16).ok_or_else(|| bad("truncated"))?;
    let tri_count = u32_at(data, 20).ok_or_else(|| bad("truncated"))?;
    let offsets = parse_offsets(data)?;
    validate_bounds(data, &offsets, file_count, tri_count)?;
    let [
        off_files,
        off_paths,
        off_syms,
        off_names,
        off_tri,
        off_post,
        _,
    ] = offsets;
    Ok(ParsedHeader {
        file_count,
        tri_count,
        has_symbols,
        off_files,
        off_paths,
        off_syms,
        off_names,
        off_tri,
        off_post,
    })
}

fn build_path_index(index: &TextIndex, file_count: u32) -> io::Result<HashMap<String, u32>> {
    let mut by_path = HashMap::with_capacity(file_count as usize);
    for id in 0..file_count {
        let meta = index.file(id).ok_or_else(|| bad("bad file entry"))?;
        by_path.insert(meta.path.to_string(), id);
    }
    Ok(by_path)
}

impl TextIndex {
    /// Map and validate `path`.
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_for_format(path, TextIndexFormat::NATIVE)
    }

    pub(crate) fn open_for_format(path: &Path, format: TextIndexFormat) -> io::Result<Self> {
        let file = File::open(path)?;
        // SAFETY: the index is only ever replaced by an atomic rename of a new
        // file; the mapped inode is never modified in place.
        let map = unsafe { Mmap::map(&file)? };
        let parsed = parse_header(&map, format)?;
        let mut index = Self {
            map,
            file_count: parsed.file_count,
            tri_count: parsed.tri_count,
            has_symbols: parsed.has_symbols,
            off_files: parsed.off_files,
            off_paths: parsed.off_paths,
            off_syms: parsed.off_syms,
            off_names: parsed.off_names,
            off_tri: parsed.off_tri,
            off_post: parsed.off_post,
            by_path: HashMap::new(),
        };
        index.by_path = build_path_index(&index, parsed.file_count)?;
        Ok(index)
    }

    /// Number of files in the table.
    pub fn file_count(&self) -> u32 {
        self.file_count
    }

    /// Number of distinct trigrams.
    pub fn trigram_count(&self) -> u32 {
        self.tri_count
    }

    /// Were symbol spans recorded at build time?
    pub fn has_symbols(&self) -> bool {
        self.has_symbols
    }

    /// Size of the index file in bytes.
    pub fn bytes(&self) -> usize {
        self.map.len()
    }

    /// Id of a relative path.
    pub fn id_of(&self, rel: &str) -> Option<u32> {
        self.by_path.get(rel).copied()
    }

    /// File table entry.
    pub fn file(&self, id: u32) -> Option<FileMeta<'_>> {
        if id >= self.file_count {
            return None;
        }
        let at = self.off_files + id as usize * FILE_ENTRY;
        let data = &self.map[..];
        let path_off = u32_at(data, at)? as usize;
        let path_len = u32_at(data, at + 4)? as usize;
        let path = data.get(self.off_paths + path_off..self.off_paths + path_off + path_len)?;
        Some(FileMeta {
            path: std::str::from_utf8(path).ok()?,
            size: u64_at(data, at + 8)?,
            mtime_ns: i64::from_le_bytes(data.get(at + 16..at + 24)?.try_into().ok()?),
            ctime_ns: i64::from_le_bytes(data.get(at + 24..at + 32)?.try_into().ok()?),
            ino: u64_at(data, at + 32)?,
            sym_start: u32_at(data, at + 40)?,
            sym_count: u32_at(data, at + 44)?,
            flags: u32_at(data, at + 48)?,
        })
    }

    /// Iterate file ids.
    pub fn file_ids(&self) -> impl Iterator<Item = u32> {
        0..self.file_count
    }

    fn tri_entry(&self, tri: Trigram) -> Option<(usize, usize, u32)> {
        let data = &self.map[..];
        let (mut lo, mut hi) = (0usize, self.tri_count as usize);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let at = self.off_tri + mid * TRI_ENTRY;
            let value = u32_at(data, at)?;
            match value.cmp(&tri) {
                std::cmp::Ordering::Equal => {
                    return Some((
                        u32_at(data, at + 4)? as usize,
                        u32_at(data, at + 8)? as usize,
                        u32_at(data, at + 12)?,
                    ));
                }
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    }

    /// Number of files containing `tri` (0 when absent).
    pub fn doc_count(&self, tri: Trigram) -> u32 {
        self.tri_entry(tri).map_or(0, |(_, _, count)| count)
    }

    /// Ascending file ids containing `tri`.
    pub fn postings(&self, tri: Trigram) -> Vec<u32> {
        let Some((offset, len, count)) = self.tri_entry(tri) else {
            return Vec::new();
        };
        let Some(bytes) = self
            .map
            .get(self.off_post + offset..self.off_post + offset + len)
        else {
            return Vec::new();
        };
        // `count` is an unvalidated header field; a torn index claiming
        // u32::MAX postings must not turn into a ~17 GiB allocation before
        // the varint decode (which is bounded by the section bytes anyway).
        let capacity = (count as usize).min(bytes.len());
        let mut out = Vec::with_capacity(capacity);
        let (mut pos, mut previous) = (0usize, 0u32);
        while pos < bytes.len() {
            let Some(delta) = read_varint(bytes, &mut pos) else {
                return Vec::new();
            };
            previous = if out.is_empty() {
                delta
            } else {
                previous + delta
            };
            out.push(previous);
        }
        out
    }

    /// Every recorded symbol of file `id` as `(name, kind, start, end)`, by start offset.
    pub fn symbols(&self, id: u32) -> Vec<(String, &'static str, u32, u32)> {
        let Some(meta) = self.file(id) else {
            return Vec::new();
        };
        self.symbols_in(meta)
            .map(|(name, kind, start, end)| (name.into_owned(), kind, start, end))
            .collect()
    }

    /// Iterate the file's symbol names without allocating for valid UTF-8.
    /// Keep lossy decoding for malformed names, as in the owned API.
    pub(super) fn symbols_in(
        &self,
        meta: FileMeta<'_>,
    ) -> impl Iterator<Item = (Cow<'_, str>, &'static str, u32, u32)> {
        let symbol_table = self
            .map
            .get(self.off_syms..self.off_names)
            .unwrap_or_default();
        let names = self
            .map
            .get(self.off_names..self.off_tri)
            .unwrap_or_default();
        let (entries, _) = symbol_table.as_chunks::<SYM_ENTRY>();
        entries
            .iter()
            .skip(meta.sym_start as usize)
            .take(meta.sym_count as usize)
            .filter_map(|entry| {
                let (start, end) = (u32_at(entry, 0)?, u32_at(entry, 4)?);
                let name_off = u32_at(entry, 8)? as usize;
                let packed = u32_at(entry, 12)?;
                let len = (packed & 0xff_ffff) as usize;
                let name = names.get(name_off..name_off.checked_add(len)?)?;
                let kind = KINDS
                    .get((packed >> 24) as usize)
                    .copied()
                    .unwrap_or("other");
                Some((String::from_utf8_lossy(name), kind, start, end))
            })
    }

    /// The innermost recorded symbol containing byte offset `offset` in file `id`.
    pub fn enclosing_symbol(
        &self,
        id: u32,
        offset: usize,
    ) -> Option<(String, &'static str, u32, u32)> {
        let meta = self.file(id)?;
        let data = &self.map[..];
        let mut best: Option<(u32, u32, u32, u32)> = None; // start,end,name_off,packed
        for i in 0..meta.sym_count {
            let at = self.off_syms + (meta.sym_start + i) as usize * SYM_ENTRY;
            let (start, end) = (u32_at(data, at)?, u32_at(data, at + 4)?);
            if start as usize > offset {
                break; // spans are sorted by start
            }
            if (offset as u64) < u64::from(end)
                && best.is_none_or(|(bs, be, _, _)| end - start <= be - bs)
            {
                best = Some((start, end, u32_at(data, at + 8)?, u32_at(data, at + 12)?));
            }
        }
        let (start, end, name_off, packed) = best?;
        let len = (packed & 0xff_ffff) as usize;
        let name =
            data.get(self.off_names + name_off as usize..self.off_names + name_off as usize + len)?;
        let kind = KINDS
            .get((packed >> 24) as usize)
            .copied()
            .unwrap_or("other");
        Some((String::from_utf8_lossy(name).into_owned(), kind, start, end))
    }
}

#[cfg(test)]
mod tests {
    use super::super::trigram::literal_trigrams;
    use super::*;

    fn input(path: &str, text: &str, symbols: Vec<SymbolSpan>) -> FileInput {
        FileInput {
            rel_path: path.to_string(),
            size: text.len() as u64,
            mtime_ns: 7,
            ctime_ns: 0,
            ino: 0,
            flags: 0,
            trigrams: literal_trigrams(text.as_bytes()),
            symbols,
        }
    }

    #[test]
    fn test_varint_round_trip() {
        for value in [0u32, 1, 127, 128, 300, 16_383, 16_384, u32::MAX >> 4] {
            let mut buf = Vec::new();
            push_varint(&mut buf, value);
            let mut pos = 0;
            assert_eq!(read_varint(&buf, &mut pos), Some(value));
            assert_eq!(pos, buf.len());
        }
        assert_eq!(read_varint(&[0x80], &mut 0), None);
    }

    #[test]
    fn test_borrowed_symbols_keep_owned_api_and_bound_invalid_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("search.bin");
        let file = input(
            "a.rs",
            "Ä",
            vec![SymbolSpan {
                start: 0,
                end: 2,
                kind: 0,
                name: "Ä".into(),
            }],
        );
        write_index(&path, &[file], true).unwrap();
        let index = TextIndex::open(&path).unwrap();
        let meta = index.file(0).unwrap();
        let (name, kind, start, end) = index.symbols_in(meta).next().unwrap();
        assert!(matches!(name, Cow::Borrowed("Ä")));
        assert_eq!(index.symbols(0), [(name.into_owned(), kind, start, end)]);
        let names = index.off_names;
        drop(index);

        // Update only this closed fixture, never a mapped index in place.
        let mut data = std::fs::read(&path).unwrap();
        data[names] = 0xff;
        std::fs::write(&path, &data).unwrap();
        let index = TextIndex::open(&path).unwrap();
        let (name, ..) = index.symbols_in(index.file(0).unwrap()).next().unwrap();
        assert_eq!(&name, "��");
        assert!(matches!(name, Cow::Owned(_)));
        drop(index);

        // Offset 48 is off_syms. A reversed range must not panic.
        data[48..56].copy_from_slice(&((names + 1) as u64).to_le_bytes());
        std::fs::write(&path, &data).unwrap();
        let broken = TextIndex::open(&path).unwrap();
        assert!(broken.symbols(0).is_empty());
    }

    #[test]
    fn test_index_round_trip_postings_files_and_symbols() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("textindex/index.bin");
        let files = vec![
            input(
                "a.rs",
                "fn alpha() { beta(); }",
                vec![SymbolSpan {
                    start: 0,
                    end: 22,
                    kind: kind_code("function"),
                    name: "alpha".into(),
                }],
            ),
            input("b.rs", "fn beta() {}", vec![]),
            FileInput {
                flags: FLAG_BINARY,
                ..input("c.bin", "", vec![])
            },
        ];
        write_index(&path, &files, true).unwrap();
        let index = TextIndex::open(&path).unwrap();

        assert_eq!(index.file_count(), 3);
        assert!(index.has_symbols());
        assert_eq!(index.file(1).unwrap().path, "b.rs");
        assert_eq!(index.file(2).unwrap().flags, FLAG_BINARY);
        assert_eq!(index.id_of("a.rs"), Some(0));

        let beta = literal_trigrams(b"beta");
        assert_eq!(index.postings(beta[0]), vec![0, 1]);
        let alpha = literal_trigrams(b"alph");
        assert_eq!(index.postings(alpha[0]), vec![0]);
        assert_eq!(index.doc_count(alpha[0]), 1);
        assert!(index.postings(literal_trigrams(b"zzz")[0]).is_empty());

        let (name, kind, start, end) = index.enclosing_symbol(0, 10).unwrap();
        assert_eq!(
            (name.as_str(), kind, start, end),
            ("alpha", "function", 0, 22)
        );
        assert!(index.enclosing_symbol(0, 22).is_none());
        assert!(index.enclosing_symbol(1, 3).is_none());
    }

    #[test]
    fn test_innermost_symbol_wins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("i.bin");
        let spans = vec![
            SymbolSpan {
                start: 0,
                end: 100,
                kind: kind_code("class"),
                name: "Outer".into(),
            },
            SymbolSpan {
                start: 20,
                end: 40,
                kind: kind_code("method"),
                name: "inner".into(),
            },
        ];
        write_index(&path, &[input("x.py", &"x".repeat(100), spans)], true).unwrap();
        let index = TextIndex::open(&path).unwrap();
        assert_eq!(index.enclosing_symbol(0, 25).unwrap().0, "inner");
        assert_eq!(index.enclosing_symbol(0, 50).unwrap().0, "Outer");
    }

    #[test]
    fn test_fixed_project_publishers_keep_distinct_payloads_in_either_order() {
        for unix_first in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let storage = dir.path();
            let unix_path = TextIndexFormat::UnixV5.path(storage);
            let windows_path = TextIndexFormat::LegacyV4.path(storage);
            let unix =
                ProjectIndexOutput::reserve_for_format(storage, TextIndexFormat::UnixV5).unwrap();
            let windows =
                ProjectIndexOutput::reserve_for_format(storage, TextIndexFormat::LegacyV4).unwrap();
            assert_ne!(unix.stage.dir, windows.stage.dir);
            assert!(!unix_path.exists());
            assert!(!windows_path.exists());
            let unix_rows = [input("first.rs", "fn first() {}", vec![])];
            let windows_rows = [input("second.rs", "fn second() {}", vec![])];
            if unix_first {
                unix.publish_index(&unix_rows, false).unwrap();
                assert!(!windows_path.exists());
                windows.publish_index(&windows_rows, false).unwrap();
            } else {
                windows.publish_index(&windows_rows, false).unwrap();
                assert!(!unix_path.exists());
                unix.publish_index(&unix_rows, false).unwrap();
            }
            let unix = TextIndex::open_for_format(&unix_path, TextIndexFormat::UnixV5).unwrap();
            let windows =
                TextIndex::open_for_format(&windows_path, TextIndexFormat::LegacyV4).unwrap();
            assert_eq!(unix.file(0).unwrap().path, "first.rs");
            assert_eq!(windows.file(0).unwrap().path, "second.rs");
            assert_eq!(
                std::fs::read_dir(unix_path.parent().unwrap())
                    .unwrap()
                    .count(),
                2
            );
        }
    }

    #[test]
    fn test_public_publishers_accept_distinct_arbitrary_output_names() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("LX000000.LTX");
        let second = dir.path().join("index.bin");
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                write_index(&first, &[input("first.rs", "fn first() {}", vec![])], false).unwrap();
            });
            scope.spawn(|| {
                start.wait();
                write_index(
                    &second,
                    &[input("second.rs", "fn second() {}", vec![])],
                    false,
                )
                .unwrap();
            });
        });
        assert_eq!(
            TextIndex::open(&first).unwrap().file(0).unwrap().path,
            "first.rs"
        );
        assert_eq!(
            TextIndex::open(&second).unwrap().file(0).unwrap().path,
            "second.rs"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn test_discarding_a_project_reservation_preserves_peer_and_old_final() {
        let dir = tempfile::tempdir().unwrap();
        let format = TextIndexFormat::NATIVE;
        let path = format.path(dir.path());
        write_index(&path, &[input("old.rs", "fn old() {}", vec![])], false).unwrap();
        let old = std::fs::read(&path).unwrap();
        let abandoned = ProjectIndexOutput::reserve(dir.path()).unwrap();
        let peer = ProjectIndexOutput::reserve(dir.path()).unwrap();
        let abandoned_path = abandoned.stage.dir.clone();
        let peer_path = peer.stage.file.clone();
        drop(abandoned);
        assert!(!abandoned_path.exists());
        assert!(peer_path.is_file());
        assert_eq!(std::fs::read(&path).unwrap(), old);
        peer.publish_index(&[input("new.rs", "fn new() {}", vec![])], false)
            .unwrap();
        assert_eq!(
            TextIndex::open(&path).unwrap().file(0).unwrap().path,
            "new.rs"
        );
    }

    #[test]
    fn test_public_arbitrary_output_cannot_rename_a_project_stage_directory() {
        let dir = tempfile::tempdir().unwrap();
        let reserved = ProjectIndexOutput::reserve(dir.path()).unwrap();
        let project_final = reserved.destination.clone();
        let caller_named_output = reserved.stage.dir.clone();
        let rows = [input("public.rs", "fn public() {}", vec![])];

        assert!(write_index(&caller_named_output, &rows, false).is_err());
        assert!(reserved.stage.file.is_file());
        assert!(!project_final.exists());
        let public_peer = project_final.with_file_name("custom-name.LTX");
        write_index(&public_peer, &rows, false).unwrap();
        assert!(!project_final.exists());
        assert_eq!(
            TextIndex::open(&public_peer).unwrap().file(0).unwrap().path,
            "public.rs"
        );
        reserved
            .publish_index(&[input("project.rs", "fn project() {}", vec![])], false)
            .unwrap();

        // The same otherwise legal basename is available to the public
        // writer after the private reservation completes; no name ban.
        write_index(&caller_named_output, &rows, false).unwrap();
        assert_eq!(
            TextIndex::open(&caller_named_output)
                .unwrap()
                .file(0)
                .unwrap()
                .path,
            "public.rs"
        );
        assert_eq!(
            TextIndex::open(&project_final)
                .unwrap()
                .file(0)
                .unwrap()
                .path,
            "project.rs"
        );
    }

    #[test]
    fn test_project_reservation_does_not_reuse_a_colliding_directory_or_file() {
        let dir = tempfile::tempdir().unwrap();
        let format = TextIndexFormat::NATIVE;
        let destination = format.path(dir.path());
        let parent = destination.parent().unwrap();
        std::fs::create_dir_all(parent).unwrap();
        let pid = std::process::id();
        let seq = STAGING_NUMBER_MASK.wrapping_sub(pid.wrapping_mul(0x9e37_79b9));
        let occupied_dir = parent.join("LXFFFFFF.LTX");
        std::fs::create_dir(&occupied_dir).unwrap();
        std::fs::write(occupied_dir.join("someone-elses.bin"), b"another writer").unwrap();
        let occupied_file = parent.join("LX000000.LTX");
        std::fs::write(&occupied_file, b"existing public output").unwrap();

        let sequence = std::sync::atomic::AtomicU64::new(u64::from(seq));
        let reserved =
            ProjectIndexOutput::reserve_with_sequence(dir.path(), format, &sequence).unwrap();
        assert!(reserved.stage.dir.ends_with("LX000001.LTX"));
        assert!(!destination.exists());
        drop(reserved);
        assert_eq!(
            std::fs::read(occupied_dir.join("someone-elses.bin")).unwrap(),
            b"another writer"
        );
        assert_eq!(
            std::fs::read(occupied_file).unwrap(),
            b"existing public output"
        );
    }

    #[test]
    fn test_project_output_drops_stage_if_atomic_replace_fails() {
        let dir = tempfile::tempdir().unwrap();
        let output = ProjectIndexOutput::reserve(dir.path()).unwrap();
        let destination = output.destination.clone();
        let stage = output.stage.dir.clone();
        std::fs::create_dir(&destination).unwrap();

        assert!(output.publish_index(&[], false).is_err());
        assert!(!stage.exists());
        assert!(destination.is_dir());
    }

    #[test]
    fn test_build_stats_charge_project_reservation_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut output = ProjectIndexOutput::reserve(&root.join(".leindex")).unwrap();
        let reservation = Duration::from_millis(400);
        output.reservation_elapsed = reservation;
        let before = Instant::now();
        let stats =
            super::super::engine::build_index_reserved(root, output, HashMap::new()).unwrap();
        assert!(
            (reservation.as_millis()..=(reservation + before.elapsed()).as_millis())
                .contains(&stats.millis)
        );
    }

    #[test]
    fn test_native_formats_reject_foreign_and_unknown_versions() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.bin");
        write_index(&source, &[], false).unwrap();
        let mut bytes = std::fs::read(source).unwrap();
        for (format, expected, foreign) in [
            (TextIndexFormat::LegacyV4, 4u32, 5u32),
            (TextIndexFormat::UnixV5, 5u32, 4u32),
        ] {
            let path = format.path(dir.path());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            bytes[8..12].copy_from_slice(&expected.to_le_bytes());
            std::fs::write(&path, &bytes).unwrap();
            assert_eq!(
                TextIndex::open_for_format(&path, format)
                    .unwrap()
                    .file_count(),
                0
            );
            for rejected in [foreign, 6, u32::MAX] {
                bytes[8..12].copy_from_slice(&rejected.to_le_bytes());
                std::fs::write(&path, &bytes).unwrap();
                let error = TextIndex::open_for_format(&path, format)
                    .expect_err("foreign and unknown versions are unreadable");
                assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
                assert!(error.to_string().contains("unsupported version"));
            }
        }
    }

    #[test]
    fn test_corrupt_or_truncated_files_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("i.bin");
        write_index(&path, &[input("a.rs", "hello world", vec![])], false).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() - 5]).unwrap();
        assert!(TextIndex::open(&path).is_err());
        std::fs::write(&path, b"not an index at all, definitely not one........").unwrap();
        assert!(TextIndex::open(&path).is_err());
    }
}

//! Filesystem state a destructive Git preview can bind. The snapshot is
//! conservative: when a footprint cannot be read within budget, no token is
//! issued or accepted. It is an observation, not a lock against other Git
//! clients or editors between validation and execution.

use super::git_apply_exec::git_command_sync;
use super::git_diff_handler::drain_git_output;
use super::protocol::JsonRpcError;
use std::collections::BTreeSet;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

const MAX_PROBE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ENTRIES: usize = 16_384;
const MAX_CONTENT_BYTES: u64 = 128 * 1024 * 1024;
const MAX_DEPTH: usize = 64;

pub(super) fn digest(
    root: &Path,
    argv: &[String],
    reset_target: Option<&str>,
) -> Result<Option<String>, JsonRpcError> {
    footprint(root, argv, reset_target).map_err(|error| {
        JsonRpcError::invalid_params_with_suggestion(
            format!("cannot safely bind the destructive Git preview: {error}"),
            "Inspect the worktree and use Git directly if it cannot be reviewed within the preview limits"
                .to_string(),
        )
    })
}

fn footprint(
    root: &Path,
    argv: &[String],
    reset_target: Option<&str>,
) -> io::Result<Option<String>> {
    let Some(command) = argv.first().map(String::as_str) else {
        return Ok(None);
    };
    let (root, paths) = match command {
        "clean" => (root.to_path_buf(), clean_paths(root, &argv[1..])?),
        "reset" if argv.get(1).is_some_and(|flag| flag == "--hard") => {
            let target =
                reset_target.ok_or_else(|| invalid("hard reset target does not resolve"))?;
            let root = git_probe(root, &["rev-parse", "--show-toplevel"])?;
            let root =
                PathBuf::from(native_path(root.strip_suffix(b"\n").ok_or_else(|| {
                    invalid("Git returned an unterminated worktree root")
                })?)?);
            if !root.is_absolute() {
                return Err(invalid("Git did not resolve an absolute worktree root"));
            }
            (root.clone(), reset_paths(&root, target)?)
        }
        _ => return Ok(None),
    };
    let root = root.canonicalize()?;
    let mut observation = Observation::new();
    for path in paths {
        observation.observe_path(&root, &path)?;
    }
    Ok(Some(observation.hash.finalize().to_hex().to_string()))
}

/// Run read-only Git with a bounded response. The dry-run is human-oriented,
/// so pin its locale and pathname quoting, and refuse unknown output formats.
fn git_probe(root: &Path, args: &[&str]) -> io::Result<Vec<u8>> {
    let mut command = git_command_sync(root);
    let child = command
        .env("LC_ALL", "C")
        .args(["-c", "core.quotePath=true", "-c", "color.ui=false"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (bytes, truncated) = drain_git_output(child, MAX_PROBE_BYTES)?;
    if truncated {
        return Err(invalid(
            "Git's affected-path probe exceeded its byte budget",
        ));
    }
    Ok(bytes)
}

fn clean_paths(root: &Path, flags: &[String]) -> io::Result<BTreeSet<PathBuf>> {
    let mut args = vec!["clean", "--dry-run"];
    args.extend(flags.iter().map(String::as_str));
    let output = git_probe(root, &args)?;
    let mut paths = BTreeSet::new();
    for line in output
        .split(|byte| *byte == b'\n')
        .filter(|s| !s.is_empty())
    {
        if line.starts_with(b"Would skip repository ") {
            continue; // exactly one force flag; Git will retain this repository
        }
        let raw = line
            .strip_prefix(b"Would remove ")
            .ok_or_else(|| invalid("unrecognized Git clean dry-run output"))?;
        paths.insert(relative_path(&unquote_git_path(raw)?)?);
    }
    Ok(paths)
}

/// A hard reset may remove untracked/ignored obstructions as well as
/// overwrite tracked content. Consult the CURRENT index and the reviewed
/// TARGET tree (including additions and removals), then observe the filesystem
/// shape at those names and any obstructing ancestors.
fn reset_paths(root: &Path, target: &str) -> io::Result<BTreeSet<PathBuf>> {
    let mut paths = BTreeSet::new();
    for output in [
        git_probe(root, &["ls-files", "--cached", "-z"])?,
        git_probe(root, &["ls-tree", "-r", "-z", "--name-only", target])?,
    ] {
        if output.is_empty() {
            continue;
        }
        let names = output
            .strip_suffix(&[0])
            .ok_or_else(|| invalid("Git returned an unterminated path inventory"))?;
        for raw in names.split(|byte| *byte == 0) {
            paths.insert(relative_path(raw)?);
        }
    }
    Ok(paths)
}

fn native_path(bytes: &[u8]) -> io::Result<std::ffi::OsString> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(std::ffi::OsStr::from_bytes(bytes).to_owned())
    }
    #[cfg(not(unix))]
    {
        std::str::from_utf8(bytes)
            .map(Into::into)
            .map_err(|_| invalid("Git path is not valid UTF-8 on this platform"))
    }
}

fn relative_path(raw: &[u8]) -> io::Result<PathBuf> {
    let path = PathBuf::from(native_path(raw)?);
    if raw.is_empty()
        || raw.contains(&0)
        || !path.components().all(
            |part| matches!(part, Component::Normal(name) if !name.eq_ignore_ascii_case(".git")),
        )
    {
        return Err(invalid("Git returned an unsupported affected path"));
    }
    Ok(path)
}

/// Git's C-quoted pathname format: standard single-byte escapes or three
/// octal digits. Preserve raw bytes; lossy UTF-8 could make paths alias.
fn unquote_git_path(raw: &[u8]) -> io::Result<Vec<u8>> {
    let Some(quoted) = raw.strip_prefix(b"\"") else {
        return Ok(raw.to_vec());
    };
    let body = quoted
        .strip_suffix(b"\"")
        .ok_or_else(|| invalid("unterminated Git pathname quote"))?;
    let mut bytes = body.iter().copied();
    let mut result = Vec::with_capacity(body.len());
    while let Some(b) = bytes.next() {
        let value = match b {
            b'\\' => match bytes.next() {
                Some(b'a') => 7,
                Some(b'b') => 8,
                Some(b't') => b'\t',
                Some(b'n') => b'\n',
                Some(b'v') => 11,
                Some(b'f') => 12,
                Some(b'r') => b'\r',
                Some(b'\"') => b'\"',
                Some(b'\\') => b'\\',
                Some(first @ b'0'..=b'3') => {
                    let second = octal(bytes.next())?;
                    let third = octal(bytes.next())?;
                    (first - b'0') * 64 + second * 8 + third
                }
                _ => return Err(invalid("unsupported Git pathname escape")),
            },
            b'\"' => return Err(invalid("unexpected Git pathname quote")),
            b => b,
        };
        result.push(value);
    }
    Ok(result)
}

fn octal(byte: Option<u8>) -> io::Result<u8> {
    match byte {
        Some(byte @ b'0'..=b'7') => Ok(byte - b'0'),
        _ => Err(invalid("invalid Git pathname octal escape")),
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

struct Observation {
    hash: blake3::Hasher,
    entries: BTreeSet<PathBuf>,
    expanded_dirs: BTreeSet<PathBuf>,
    remaining: u64,
}

impl Observation {
    fn new() -> Self {
        Self {
            hash: blake3::Hasher::new(),
            entries: BTreeSet::new(),
            expanded_dirs: BTreeSet::new(),
            remaining: MAX_CONTENT_BYTES,
        }
    }

    /// Walk directory components separately. If an ancestor is missing or
    /// is a non-directory obstruction, capture that fact without following it.
    fn observe_path(&mut self, root: &Path, target: &Path) -> io::Result<()> {
        let mut relative = PathBuf::new();
        let mut parts = target.components().peekable();
        let mut depth = 0;
        while let Some(part) = parts.next() {
            depth += 1;
            relative.push(part.as_os_str());
            let metadata = self.observe_node(root, &relative, depth)?;
            let Some(metadata) = metadata.filter(|metadata| metadata.is_dir()) else {
                return Ok(());
            };
            if parts.peek().is_none() {
                self.observe_descendants(root, &relative, &metadata, depth)?;
            }
        }
        Ok(())
    }

    fn observe_node(
        &mut self,
        root: &Path,
        relative: &Path,
        depth: usize,
    ) -> io::Result<Option<Metadata>> {
        if depth > MAX_DEPTH
            || relative
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(".git"))
        {
            return Err(invalid(
                "affected path exceeds depth limit or contains Git metadata",
            ));
        }
        let path = root.join(relative);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if !self.entries.insert(relative.to_path_buf()) {
            return Ok(metadata);
        }
        if self.entries.len() > MAX_ENTRIES {
            return Err(invalid("affected worktree exceeds its path budget"));
        }
        self.frame(relative.as_os_str().as_encoded_bytes());
        match &metadata {
            None => {
                self.hash.update(b"M");
            }
            Some(metadata) => self.observe_value(&path, metadata)?,
        }
        Ok(metadata)
    }

    fn observe_descendants(
        &mut self,
        root: &Path,
        relative: &Path,
        metadata: &Metadata,
        depth: usize,
    ) -> io::Result<()> {
        if !metadata.is_dir() || !self.expanded_dirs.insert(relative.to_path_buf()) {
            return Ok(());
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(root.join(relative))? {
            if names.len() == MAX_ENTRIES {
                return Err(invalid("affected directory exceeds its path budget"));
            }
            names.push(entry?.file_name());
        }
        names.sort_unstable();
        for name in names {
            let child = relative.join(name);
            let metadata = self
                .observe_node(root, &child, depth + 1)?
                .ok_or_else(|| invalid("affected directory changed during its preview"))?;
            self.observe_descendants(root, &child, &metadata, depth + 1)?;
        }
        Ok(())
    }

    fn frame(&mut self, bytes: &[u8]) {
        self.hash.update(&(bytes.len() as u64).to_le_bytes());
        self.hash.update(bytes);
    }

    fn observe_value(&mut self, path: &Path, metadata: &Metadata) -> io::Result<()> {
        let kind = metadata.file_type();
        if kind.is_symlink() {
            self.hash.update(b"L");
            self.frame(fs::read_link(path)?.as_os_str().as_encoded_bytes());
        } else if kind.is_dir() {
            self.hash.update(b"D");
        } else if kind.is_file() {
            self.hash.update(b"F");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                self.hash
                    .update(&metadata.permissions().mode().to_le_bytes());
            }
            #[cfg(not(unix))]
            self.hash
                .update(&[u8::from(metadata.permissions().readonly())]);
            self.observe_file(path, metadata)?;
        } else {
            return Err(invalid(
                "affected worktree contains an unsupported file type",
            ));
        }
        Ok(())
    }

    fn observe_file(&mut self, path: &Path, before: &Metadata) -> io::Result<()> {
        let length = before.len();
        if length > self.remaining {
            return Err(invalid("affected file contents exceed the byte budget"));
        }
        let mut options = File::options();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = options.open(path)?;
        if !stable_file(before, &file.metadata()?) {
            return Err(invalid("affected file changed during its preview"));
        }
        self.hash.update(&length.to_le_bytes());
        let mut read = 0;
        let mut buffer = [0u8; 16 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            read += count as u64;
            if read > length {
                return Err(invalid("affected file grew during its preview"));
            }
            if count == 0 {
                break;
            }
            self.hash.update(&buffer[..count]);
        }
        if read != length || !stable_file(before, &file.metadata()?) {
            return Err(invalid("affected file changed during its preview"));
        }
        self.remaining -= length;
        Ok(())
    }
}

fn stable_file(before: &Metadata, after: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != after.dev()
            || before.ino() != after.ino()
            || before.mode() != after.mode()
            || before.ctime() != after.ctime()
            || before.ctime_nsec() != after.ctime_nsec()
        {
            return false;
        }
    }
    after.is_file()
        && before.len() == after.len()
        && before.modified().ok() == after.modified().ok()
}

#[cfg(test)]
#[path = "git_apply_worktree_test.rs"]
mod tests;

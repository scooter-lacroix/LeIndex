//! Project text-index lifecycle: locate, load (cached), build, and feed it
//! symbol spans decoded from the published generation's Pdg layer.

use crate::search::textsearch::engine::list_files_with_directory_filter;
use crate::search::textsearch::{
    BuildStats, SymbolSpan, TextIndex, build_index,
    engine::build_index_reserved,
    index::{ProjectIndexOutput, TextIndexFormat},
    kind_code, list_files,
};
use crate::storage::generation::{
    PdgReader, graph_codec::GraphCodecError, snapshot::with_current_pdg,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;
use tracing::{debug, info, warn};

/// Projects with more files than this are not indexed inline on first use
/// (a background build is started instead and the call scans live).
pub const INLINE_BUILD_MAX_FILES: usize = 20_000;

/// Location of the native index inside a project's storage root.
pub fn index_path(storage: &Path) -> PathBuf {
    TextIndexFormat::NATIVE.path(storage)
}

type Cache = Mutex<HashMap<PathBuf, (SystemTime, Arc<TextIndex>)>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Load the index at `storage`, reusing the mapped copy while the file is
/// unchanged. A rebuilt index (atomic rename) has a new mtime and is reloaded.
pub fn load(storage: &Path) -> Option<Arc<TextIndex>> {
    load_for_format(storage, TextIndexFormat::NATIVE)
}

fn load_for_format(storage: &Path, format: TextIndexFormat) -> Option<Arc<TextIndex>> {
    let path = format.path(storage);
    let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
    if let Ok(guard) = cache().lock()
        && let Some((seen, index)) = guard.get(&path)
        && *seen == modified
    {
        return Some(Arc::clone(index));
    }
    match TextIndex::open_for_format(&path, format) {
        Ok(index) => {
            let index = Arc::new(index);
            if let Ok(mut guard) = cache().lock() {
                guard.insert(path, (modified, Arc::clone(&index)));
            }
            Some(index)
        }
        Err(error) => {
            warn!("Ignoring unreadable text index {}: {error}", path.display());
            None
        }
    }
}

/// Symbol spans per root-relative path, decoded from the published
/// generation's Pdg layer — the sole graph store after the write flip (the
/// catalog no longer carries graph rows). `storage` is the project's storage
/// root (where `<storage>/generations/<CURRENT>` lives); byte ranges come from
/// the graph nodes and empty ranges are ignored.
pub fn symbols_from_generation(storage: &Path, root: &Path) -> HashMap<String, Vec<SymbolSpan>> {
    with_current_pdg(storage, |reader| symbols_from_pdg_layer(reader, root))
        .ok()
        .flatten()
        .and_then(Result::ok)
        .unwrap_or_default()
}

/// Project only the immutable node spans; graph edges, lookup indexes and
/// trigrams do not participate in building this layer.
fn symbols_from_pdg_layer(
    reader: &PdgReader,
    root: &Path,
) -> Result<HashMap<String, Vec<SymbolSpan>>, GraphCodecError> {
    let mut out: HashMap<String, Vec<SymbolSpan>> = HashMap::new();
    for index in 0..reader.num_nodes() {
        let Some(span) = reader.symbol_span(index)? else {
            continue;
        };
        let path = Path::new(span.file_path);
        let rel = path.strip_prefix(root).unwrap_or(path);
        let rel = rel.to_string_lossy().replace('\\', "/");
        out.entry(rel).or_default().push(SymbolSpan {
            start: span.start,
            end: span.end,
            kind: kind_code(span.kind),
            name: span.name.to_owned(),
        });
    }
    Ok(out)
}

/// Build (or rebuild) the index for `root` into `storage`.
pub fn build(root: &Path, storage: &Path) -> std::io::Result<BuildStats> {
    build_reserved(root, storage, reserve_project_output(storage)?)
}

fn reserve_project_output(storage: &Path) -> std::io::Result<Option<ProjectIndexOutput>> {
    if cfg!(unix) {
        ProjectIndexOutput::reserve(storage).map(Some)
    } else {
        // Windows keeps its v4 format and original file-only writer. Creating
        // a staging subdirectory would require additional permissions there.
        Ok(None)
    }
}

fn build_reserved(
    root: &Path,
    storage: &Path,
    output: Option<ProjectIndexOutput>,
) -> std::io::Result<BuildStats> {
    let symbols = symbols_from_generation(storage, root);
    let stats = match output {
        Some(output) => build_index_reserved(root, output, symbols)?,
        None => build_index(root, &index_path(storage), symbols)?,
    };
    info!(
        root = %root.display(),
        files = stats.files,
        trigrams = stats.trigrams,
        bytes = stats.bytes,
        millis = stats.millis as u64,
        "Text index built"
    );
    Ok(stats)
}

fn building() -> &'static Mutex<std::collections::HashSet<PathBuf>> {
    static SET: OnceLock<Mutex<std::collections::HashSet<PathBuf>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

/// The index for a project, building it when that is cheap.
///
/// Returns `None` (the caller scans live) when the project has never been
/// indexed — no storage directory exists and none is created here — or when it
/// is too large to index inline, in which case a detached build is started so
/// later calls are fast.
pub fn ensure(root: &Path, storage: &Path) -> Option<Arc<TextIndex>> {
    if let Some(index) = load(storage) {
        return Some(index);
    }
    if !storage.is_dir() {
        return None;
    }
    if cfg!(unix) && building().lock().is_ok_and(|set| set.contains(root)) {
        return None;
    }
    // Do not inventory or read graph spans when the destination cannot
    // create the file it needs to publish (e.g. read-only v4-only storage).
    // No failure is cached: a later search can build as soon as it is writable.
    let output = match reserve_project_output(storage) {
        Ok(output) => output,
        Err(error) => {
            warn!("Text index staging failed for {}: {error}", root.display());
            return None;
        }
    };
    let file_count = match &output {
        Some(output) => list_files_with_directory_filter(
            root,
            INLINE_BUILD_MAX_FILES + 1,
            None,
            output.input_filter(root),
        )
        .0
        .len(),
        None => list_files(root, INLINE_BUILD_MAX_FILES + 1, None).len(),
    };
    if file_count <= INLINE_BUILD_MAX_FILES {
        if let Err(error) = build_reserved(root, storage, output) {
            warn!("Text index build failed for {}: {error}", root.display());
            return None;
        }
        return load(storage);
    }
    let key = root.to_path_buf();
    if !building()
        .lock()
        .is_ok_and(|mut set| set.insert(key.clone()))
    {
        return None;
    }
    let (owned_root, storage) = (root.to_path_buf(), storage.to_path_buf());
    let result = std::thread::Builder::new().spawn(move || {
        if let Err(error) = build_reserved(&owned_root, &storage, output) {
            warn!(
                "Background text index build failed for {}: {error}",
                owned_root.display()
            );
        }
        if let Ok(mut set) = building().lock() {
            set.remove(&owned_root);
        }
    });
    match result {
        Ok(_) => debug!("Large project: text index building in the background"),
        Err(error) => {
            if let Ok(mut set) = building().lock() {
                set.remove(root);
            }
            warn!(
                "Could not start text index build for {}: {error}",
                root.display()
            );
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ensure_never_creates_storage_for_an_unindexed_project() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), "fn x() {}").unwrap();
        let storage = dir.path().join(".leindex");
        assert!(ensure(dir.path(), &storage).is_none());
        assert!(
            !storage.exists(),
            "searching must not litter an unindexed project"
        );
    }

    #[test]
    fn test_ensure_builds_once_storage_exists_and_reloads_after_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), "fn alpha_marker() {}").unwrap();
        let storage = dir.path().join(".leindex");
        std::fs::create_dir_all(&storage).unwrap();
        let first = ensure(dir.path(), &storage).expect("built inline");
        assert_eq!(first.file_count(), 1);
        let again = ensure(dir.path(), &storage).unwrap();
        assert!(
            Arc::ptr_eq(&first, &again),
            "unchanged file reuses the mapping"
        );

        std::fs::write(dir.path().join("b.rs"), "fn beta_marker() {}").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        build(dir.path(), &storage).unwrap();
        assert_eq!(load(&storage).unwrap().file_count(), 2);
    }

    #[test]
    fn test_ensure_retries_after_unavailable_output_and_then_reuses_index() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.rs"), "fn alpha_marker() {}").unwrap();
        let storage = root.join(".leindex");
        std::fs::create_dir(&storage).unwrap();
        let blocked = storage.join("textindex");
        std::fs::write(&blocked, b"reserved by a regular file").unwrap();

        assert!(ensure(root, &storage).is_none());
        assert!(ensure(root, &storage).is_none());
        assert_eq!(
            std::fs::read(&blocked).unwrap(),
            b"reserved by a regular file"
        );
        std::fs::remove_file(&blocked).unwrap();

        let current = ensure(root, &storage).unwrap();
        assert_eq!(current.file_count(), 1);
        assert!(Arc::ptr_eq(&current, &ensure(root, &storage).unwrap()));
        assert_eq!(std::fs::read_dir(blocked).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn test_unix_build_and_windows_reopen_preserve_both_shared_indexes() {
        use crate::search::textsearch::index::write_index;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.rs"), "fn alpha_marker() {}").unwrap();
        let storage = root.join(".leindex");
        let windows_path = TextIndexFormat::LegacyV4.path(&storage);
        let unix_path = index_path(&storage);
        assert_eq!(windows_path, storage.join("textindex/index.bin"));
        assert_eq!(unix_path, storage.join("textindex/index-unix.bin"));

        // A v4 fixture without platform-specific file metadata represents
        // the pre-existing Windows cache. Its physical layout is unchanged.
        write_index(&windows_path, &[], false).unwrap();
        let mut windows_bytes = std::fs::read(&windows_path).unwrap();
        windows_bytes[8..12].copy_from_slice(&4u32.to_le_bytes());
        std::fs::write(&windows_path, &windows_bytes).unwrap();

        assert!(
            load(&storage).is_none(),
            "Unix does not look in the v4 slot"
        );
        let unix = ensure(root, &storage).unwrap();
        assert_eq!(unix.file_count(), 1);
        let unix_bytes = std::fs::read(&unix_path).unwrap();
        assert_eq!(unix_bytes[8..12], 5u32.to_le_bytes());

        // Simulate the other platform's actual path and header policy on
        // this same directory. A Windows read never rebuilds a Unix file.
        let windows = load_for_format(&storage, TextIndexFormat::LegacyV4).unwrap();
        assert_eq!(windows.file_count(), 0);
        assert!(Arc::ptr_eq(&unix, &ensure(root, &storage).unwrap()));
        assert!(Arc::ptr_eq(
            &windows,
            &load_for_format(&storage, TextIndexFormat::LegacyV4).unwrap()
        ));
        assert_eq!(TextIndex::open(&unix_path).unwrap().file_count(), 1);
        assert_eq!(std::fs::read(&windows_path).unwrap(), windows_bytes);
        assert_eq!(std::fs::read(&unix_path).unwrap(), unix_bytes);
    }

    #[cfg(not(unix))]
    #[test]
    fn test_native_reopen_keeps_existing_v4_location() {
        use crate::search::textsearch::index::write_index;

        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join(".leindex");
        let previous_path = storage.join("textindex/index.bin");
        assert!(reserve_project_output(&storage).unwrap().is_none());
        assert!(
            !storage.exists(),
            "Windows selection must use the late writer"
        );
        write_index(&previous_path, &[], false).unwrap();
        assert_eq!(
            std::fs::read(&previous_path).unwrap()[8..12],
            4u32.to_le_bytes()
        );
        assert_eq!(index_path(&storage), previous_path);
        let previous = load(&storage).unwrap();
        assert!(Arc::ptr_eq(
            &previous,
            &ensure(dir.path(), &storage).unwrap()
        ));

        // A fresh managed Windows build still writes the original v4 file
        // with the historical writer and has no project staging directory.
        let fresh_storage = dir.path().join("fresh-storage");
        build(dir.path(), &fresh_storage).unwrap();
        let fresh_path = fresh_storage.join("textindex/index.bin");
        assert_eq!(
            std::fs::read(&fresh_path).unwrap()[8..12],
            4u32.to_le_bytes()
        );
        assert_eq!(
            std::fs::read_dir(fresh_path.parent().unwrap())
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn test_symbols_from_generation_is_empty_without_a_layer() {
        let dir = tempfile::tempdir().unwrap();
        // A storage root with no generation store yields no symbol spans.
        assert!(symbols_from_generation(dir.path(), dir.path()).is_empty());
    }

    #[test]
    fn test_symbols_from_pdg_layer_relativizes_paths_and_skips_empty_ranges() {
        use crate::graph::pdg::{Node, NodeType, ProgramDependenceGraph};
        use crate::storage::cas::blob::encode_blob;
        use crate::storage::generation::graph_codec::encode_pdg_v2_from_graph;
        use std::sync::Arc;

        let root = Path::new("/proj");
        let mut pdg = ProgramDependenceGraph::new();
        let file: Arc<str> = Arc::from("/proj/src/a.rs");
        pdg.add_node(Node {
            id: "fn:alpha".to_string(),
            node_type: NodeType::Function,
            name: "alpha".to_string(),
            file_path: Arc::clone(&file),
            byte_range: (3, 40),
            complexity: 1,
            language: "rust".to_string(),
        });
        pdg.add_node(Node {
            id: "fn:skip".to_string(),
            node_type: NodeType::Function,
            name: "skip".to_string(),
            file_path: file,
            byte_range: (0, 0),
            complexity: 1,
            language: "rust".to_string(),
        });

        let (layer, _) = encode_pdg_v2_from_graph(&pdg).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("pdg");
        std::fs::write(&path, encode_blob(&layer)).unwrap();
        let reader = PdgReader::open(&path).unwrap();
        let symbols = symbols_from_pdg_layer(&reader, root).unwrap();
        let spans = &symbols["src/a.rs"];
        assert_eq!(spans.len(), 1, "empty ranges are ignored");
        assert_eq!(spans[0].kind, kind_code("function"));
        assert_eq!(
            (spans[0].name.as_str(), spans[0].start, spans[0].end),
            ("alpha", 3, 40)
        );
    }
}

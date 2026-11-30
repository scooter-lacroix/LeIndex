//! A new CLI process must extend the committed corpus rather than publish only its delta.
#![cfg(feature = "cli")]

use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Output};

use leindex::cli::leindex::LeIndex;

fn run_index(home: &Path, project: &Path, force: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_leindex"));
    command
        .arg("index")
        .arg(project)
        .env("LEINDEX_HOME", home)
        .env("LEINDEX_FEATURE_NEURAL_SEARCH", "0")
        .env("LEINDEX_FEATURE_REMOTE_EMBEDDINGS", "0")
        .env("LEINDEX_CLI_SHUTDOWN_DAEMON", "1");
    if force {
        command.arg("--force");
    }
    command.output().expect("run leindex index")
}

fn index(home: &Path, project: &Path, force: bool) {
    let output = run_index(home, project, force);
    assert!(
        output.status.success(),
        "leindex index failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn test_cold_incremental_index_preserves_unchanged_graph_and_search_nodes() {
    let fixture = tempfile::tempdir().expect("fixture");
    let home = fixture.path().join("home");
    let project = fixture.path().join("project");
    let src = project.join("src");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join("keep.rs"),
        "pub fn anchor_untouched() -> u32 { 5 }\n",
    )
    .unwrap();
    std::fs::write(src.join("edit.rs"), "pub fn anchor_before() -> u32 { 6 }\n").unwrap();
    std::fs::write(
        src.join("remove.rs"),
        "pub fn anchor_deleted() -> u32 { 7 }\n",
    )
    .unwrap();
    index(&home, &project, true);

    std::fs::write(
        src.join("edit.rs"),
        "pub fn anchor_replacement() -> u32 { 8 }\n",
    )
    .unwrap();
    std::fs::remove_file(src.join("remove.rs")).unwrap();
    std::fs::write(src.join("add.rs"), "pub fn anchor_new() -> u32 { 9 }\n").unwrap();
    index(&home, &project, false);

    let mut reopened = LeIndex::new(&project).expect("open after both CLI processes exited");
    reopened
        .load_from_storage()
        .expect("read committed generation");
    let pdg = reopened.pdg().expect("persisted graph");
    let searchable: HashSet<_> = reopened
        .search_engine()
        .live_node_ids()
        .into_iter()
        .collect();
    for name in ["anchor_untouched", "anchor_replacement", "anchor_new"] {
        let node = pdg
            .find_by_name(name)
            .and_then(|id| pdg.get_node(id))
            .unwrap_or_else(|| panic!("missing symbol {name} in committed graph"));
        assert!(searchable.contains(&node.id), "missing {name} in search");
    }
    for name in ["anchor_before", "anchor_deleted"] {
        assert!(pdg.find_by_name(name).is_none(), "stale symbol {name}");
    }
}

#[test]
fn test_cold_incremental_index_refuses_missing_committed_graph() {
    use leindex::storage::cas::CasStore;
    use leindex::storage::generation::{
        LayerKind, read_current_generation, read_generation_manifest,
    };

    let fixture = tempfile::tempdir().expect("fixture");
    let home = fixture.path().join("home");
    let project = fixture.path().join("project");
    let src = project.join("src");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("keep.rs"), "pub fn anchor_untouched() {}\n").unwrap();
    index(&home, &project, true);

    let storage = project.join(".leindex");
    let generation = read_current_generation(&storage).expect("committed generation");
    let manifest = read_generation_manifest(&storage, generation).expect("committed manifest");
    let cas = CasStore::open(storage.join("cas")).expect("open CAS");
    let pdg = manifest.layers.get(&LayerKind::Pdg).expect("PDG layer");
    std::fs::remove_file(cas.blob_path(pdg)).expect("simulate a missing graph blob");

    std::fs::write(src.join("add.rs"), "pub fn anchor_new() {}\n").unwrap();
    let output = run_index(&home, &project, false);
    assert!(
        !output.status.success(),
        "a delta cannot replace a generation whose graph could not be loaded"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Failed to load the committed PDG"),
        "expected a predecessor error, got {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(read_current_generation(&storage), Some(generation));
}

#[test]
fn test_cold_index_does_not_treat_sqlite_write_as_source_verification() {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path().join("home");
    let project = fixture.path().join("project");
    let src = project.join("src");
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("keep.rs"), "pub fn anchor_existing() {}\n").unwrap();
    index(&home, &project, true);

    std::fs::write(src.join("added.rs"), "pub fn anchor_after_scan() {}\n").unwrap();
    // Opening the SQLite catalog may bump this timestamp without touching the
    // index. Force the ordering so the regression does not depend on file
    // timestamp resolution or process scheduling.
    std::fs::OpenOptions::new()
        .write(true)
        .open(project.join(".leindex/leindex.db"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(10))
        .unwrap();

    index(&home, &project, false);
    let mut reopened = LeIndex::new(&project).unwrap();
    reopened.load_from_storage().unwrap();
    let pdg = reopened.pdg().unwrap();
    assert!(pdg.find_by_name("anchor_existing").is_some());
    assert!(
        pdg.find_by_name("anchor_after_scan").is_some(),
        "the new source was skipped because the SQLite file looked newer"
    );
}

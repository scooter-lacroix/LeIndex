//! WS4 Task 14: read-path wiring onto leased mmap generations.
//!
//! Verifies (VAL-EQUIV-001/002/003) that the search/symbol/deep-analyze read
//! path hydrates from the generation store's leased mmap layers and returns
//! bit-for-bit identical results to the legacy heap-mirror path, plus the
//! no-stall (mid-index reads serve the prior generation immediately) and
//! no-writer-contention properties (readers never acquire the writer's locks,
//! so they cannot delay publication).

use super::*;
use crate::config::{LEINDEX_HOME_ENV, LeIndexConfig};
use crate::feature_flags::{
    FeatureFlag, clear_flag_overrides_for_test, lock_flag_tests, set_flag_override_for_test,
};
use crate::storage::cas::CasStore;
use crate::storage::generation::graph_codec::canonical_pdg;
use crate::storage::generation::migrate::{
    encode_empty_neural, encode_empty_tfidf, encode_pdg_layer_v2, encode_symbols_layer,
    vacuum_bytes,
};
use crate::storage::generation::{
    GenerationSnapshot, GenerationWriter, LayerKind, read_current_generation,
    read_generation_manifest,
};
use rusqlite::Connection;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

// ===========================================================================
// Fixture helpers
// ===========================================================================

/// Write a small, deterministic Rust project with distinct symbol names that
/// TF-IDF search can retrieve.
fn write_fixture_project(project: &std::path::Path) {
    std::fs::create_dir_all(project.join("src")).expect("create src");
    std::fs::write(
        project.join("src/lib.rs"),
        "pub mod auth;\npub mod db;\n\npub fn retry_operation<T>(op: impl Fn() -> T) -> T {\n    op()\n}\n\npub fn normalize_path(path: &str) -> String {\n    path.trim().to_string()\n}\n",
    )
    .expect("write lib.rs");
    std::fs::write(
        project.join("src/auth.rs"),
        "pub fn authenticate_user(username: &str, password: &str) -> bool {\n    !username.is_empty() && !password.is_empty()\n}\n\npub fn hash_password(password: &str) -> u64 {\n    password.len() as u64\n}\n\npub fn validate_token(token: &str) -> bool {\n    !token.is_empty()\n}\n\npub fn encrypt_payload(data: &[u8]) -> Vec<u8> {\n    data.to_vec()\n}\n",
    )
    .expect("write auth.rs");
    std::fs::write(
        project.join("src/db.rs"),
        "pub fn connect_database(host: &str, port: u16) -> String {\n    format!(\"{}:{}\", host, port)\n}\n\npub fn fetch_records(query: &str) -> Vec<String> {\n    vec![query.to_string()]\n}\n\npub fn build_connection_string(host: &str, port: u16) -> String {\n    connect_database(host, port)\n}\n\npub fn parse_config(content: &str) -> u64 {\n    content.len() as u64\n}\n",
    )
    .expect("write db.rs");
}

/// Full index + drop, so the live store holds the catalog the generation
/// layers are encoded from.
fn index_project_fixture(project: &std::path::Path) {
    let mut index = LeIndex::new(project).expect("create index");
    index.index_project(true).expect("index project");
}

/// Publish a CAS generation that carries the graph layers the real pipeline
/// published from the resident in-memory graph. After the D5 write flip the SQL
/// catalog holds no graph rows, so the Pdg/Symbols layers are reused from the
/// current generation's CAS blobs (the faithful graph the read path must
/// serve) rather than re-encoded from a now-empty catalog.
fn publish_live_generation(storage_root: &std::path::Path, generation: u64) {
    let cas = Arc::new(Mutex::new(
        CasStore::open(storage_root.join("cas")).expect("open cas"),
    ));
    let mut writer = GenerationWriter::new(storage_root, cas.clone());
    let db_path = storage_root.join("leindex.db");

    let db_bytes = vacuum_bytes(&db_path).expect("vacuum db");

    let current = read_current_generation(storage_root).expect("current generation");
    let manifest = read_generation_manifest(storage_root, current).expect("read manifest");
    let pdg_hash = manifest
        .layers
        .get(&LayerKind::Pdg)
        .copied()
        .expect("pdg layer");
    let symbols_hash = manifest
        .layers
        .get(&LayerKind::Symbols)
        .copied()
        .expect("symbols layer");
    let pdg_bytes = cas
        .lock()
        .expect("cas lock")
        .get(&pdg_hash)
        .expect("read pdg blob");
    let symbols_bytes = cas
        .lock()
        .expect("cas lock")
        .get(&symbols_hash)
        .expect("read symbols blob");

    writer.stage(LayerKind::Db, &db_bytes).expect("stage db");
    writer
        .stage(LayerKind::Tfidf, &encode_empty_tfidf())
        .expect("stage tfidf");
    writer
        .stage(LayerKind::Neural, &encode_empty_neural())
        .expect("stage neural");
    writer.stage(LayerKind::Pdg, &pdg_bytes).expect("stage pdg");
    writer
        .stage(LayerKind::Symbols, &symbols_bytes)
        .expect("stage symbols");
    writer.publish(generation).expect("publish generation");
}

/// Hydrate a generation-reader instance through the real flag-gated entry
/// point (`load_from_active_storage`). Requires the caller to have set the
/// `GenerationReaders` override ON (tests hold `FLAG_TEST_LOCK`).
fn hydrate_generation_instance(project: &std::path::Path) -> LeIndex {
    let mut idx = LeIndex::new(project).expect("new generation index");
    let wired = idx
        .try_hydrate_from_generation()
        .expect("hydrate from generation");
    assert!(
        wired,
        "generation read path must engage when the flag is on"
    );
    idx
}

const QUERIES: &[&str] = &[
    "authenticate user",
    "database connection",
    "password hashing",
    "token validation",
    "encrypt payload",
    "fetch records",
    "connection string",
    "parse config",
    "retry operation",
    "normalize path",
    "authentication",
    "password",
    "database",
    "connect",
    "records",
    "config",
    "token",
    "encryption",
    "retry",
    "path normalization",
    "secure login",
    "query builder",
];

// ===========================================================================
// Tests
// ===========================================================================

/// T2 (RC3): a graph-only hydrated instance (metadata-only generation: the
/// leased layers carry the graph but no heap-mirrored `leindex.db`, so
/// `active_has_indexed_files()` reports false) must still rebuild its search
/// engine in `ensure_analysis_context_loaded`. Pre-fix, the rebuild gate
/// keyed only on `active_has_indexed_files()`, the engine stayed empty
/// forever, and every search answered "project not indexed".
#[test]
fn test_engine_rebuilt_after_graph_only_hydration() {
    let _guard = lock_flag_tests();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture_project(dir.path());
    index_project_fixture(dir.path());

    set_flag_override_for_test(FeatureFlag::GenerationReaders, true);
    let mut idx = LeIndex::new(dir.path()).expect("new");
    assert!(
        idx.try_hydrate_generation_pdg_only()
            .expect("pdg-only hydrate"),
        "fixture must produce a graph-only hydrated instance"
    );
    // The discriminating state: graph resident, engine empty, no indexed
    // files visible through the heap-mirrored db probe.
    assert!(idx.pdg().is_some(), "graph must be resident");
    assert!(
        idx.search_engine().is_empty(),
        "pdg-only hydration must not populate the engine"
    );
    assert!(
        !idx.active_has_indexed_files(),
        "metadata-only generation must not look indexed via the db probe"
    );

    // The fix: this must rebuild the engine from the resident PDG.
    idx.ensure_analysis_context_loaded()
        .expect("ensure analysis context");
    clear_flag_overrides_for_test();

    assert!(
        !idx.search_engine().is_empty(),
        "engine must be rebuilt from the resident PDG even when \
         active_has_indexed_files() is false"
    );
    let results = idx
        .search("authenticate user", 10, None)
        .expect("search must work after engine rebuild");
    assert!(
        !results.is_empty(),
        "rebuilt engine must return real results, not a not-indexed lie"
    );
}

/// T3 (RC4a): a missing (or zero-node) root `index_stats.json` must not make
/// a healthy committed generation look unindexed — `load_stats_from_path`
/// falls back to the ACTIVE generation's stats copy. Pre-fix, the root copy
/// was the only source, so a lost/stale root file (e.g. after
/// `restore_latest_generation` repair, which does not rewrite it) made
/// `is_indexed()` permanently false.
#[test]
fn test_stats_fallback_to_generation_copy() {
    let _guard = lock_flag_tests();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture_project(dir.path());
    index_project_fixture(dir.path());
    let storage_root = dir.path().join(".leindex");

    // The published generation must carry its stats copy.
    let generation =
        read_current_generation(&storage_root).expect("current generation after index");
    let gen_stats = storage_root
        .join("generations")
        .join(generation.to_string())
        .join("index_stats.json");
    assert!(
        gen_stats.is_file(),
        "generation must carry index_stats.json"
    );

    // Lose the root copy (the mutable-root state repair never rewrites).
    std::fs::remove_file(storage_root.join("index_stats.json"))
        .expect("remove root index_stats.json");

    let idx = LeIndex::new(dir.path()).expect("new");
    assert!(
        idx.is_indexed(),
        "generation stats copy must keep is_indexed true after root loss"
    );
}

/// The generation read path is the single source of truth after the D5 write
/// flip (the SQL catalog no longer holds graph rows): with the flag on, the
/// search/symbol/deep-analyze read path hydrates a populated graph and search
/// engine from the leased mmap generation and serves real fixture content.
#[test]
fn test_read_path_serves_published_generation() {
    let _guard = lock_flag_tests();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture_project(dir.path());
    index_project_fixture(dir.path());

    set_flag_override_for_test(FeatureFlag::GenerationReaders, true);
    let mut generation = hydrate_generation_instance(dir.path());
    clear_flag_overrides_for_test();

    assert!(
        generation.generation_snapshot.is_some(),
        "generation instance must retain the leased snapshot"
    );
    assert!(
        !generation.search_engine().is_empty(),
        "generation instance must hydrate a populated search engine"
    );

    // The generation path must return real search results across the fixture
    // corpus (at least one deterministic query hits).
    let mut hits = 0;
    for query in QUERIES {
        let results = generation
            .search(query, 10, None)
            .unwrap_or_else(|e| panic!("generation search for {query:?} failed: {e}"));
        if !results.is_empty() {
            hits += 1;
        }
    }
    assert!(
        hits > 0,
        "the generation read path must return search results for the fixture corpus"
    );

    // The graph is the symbol / deep-analyze source: it must carry the fixture's
    // real symbols (layer-hydrated, with no SQL mirror).
    let pdg = generation
        .pdg()
        .expect("generation instance must load the pdg");
    for name in [
        "authenticate_user",
        "connect_database",
        "retry_operation",
        "hash_password",
    ] {
        assert!(
            pdg.find_by_name(name).is_some(),
            "generation graph must contain fixture symbol {name}"
        );
    }
}

#[test]
fn test_legacy_pdg_generation_falls_back_to_the_published_catalog() {
    let _guard = lock_flag_tests();
    let _reset = crate::feature_flags::FlagOverrideReset;
    set_flag_override_for_test(FeatureFlag::GenerationReaders, true);
    set_flag_override_for_test(FeatureFlag::NeuralSearch, false);
    set_flag_override_for_test(FeatureFlag::RemoteEmbeddings, false);
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn legacy_catalog_symbol() {}\n",
    )
    .unwrap();
    let index = LeIndex::new(dir.path()).unwrap();
    let storage_root = index.storage_path().to_path_buf();
    index
        .storage
        .conn()
        .execute(
            "INSERT INTO intel_nodes (project_id, node_id, file_path, symbol_name, qualified_name,
         language, node_type, complexity, content_hash, byte_range_start, byte_range_end,
         created_at, updated_at)
         VALUES (?1, 'src/lib.rs:legacy_catalog_symbol', 'src/lib.rs', 'legacy_catalog_symbol',
          'legacy_catalog_symbol', 'rust', 'function', 1, 'hash', 0, 33, 0, 0)",
            rusqlite::params![index.project_id],
        )
        .unwrap();
    let symbols = encode_symbols_layer(index.storage.conn()).unwrap();
    drop(index);

    let cas = Arc::new(Mutex::new(
        CasStore::open(storage_root.join("cas")).unwrap(),
    ));
    let mut writer = GenerationWriter::new(&storage_root, cas);
    // A valid empty positional v1 layer must hydrate the graph via SQL.
    let mut pdg = b"LIDX-PDG1".to_vec();
    pdg.extend([1, 0, 0, 0]);
    pdg.extend([0; 16]); // node, edge, string counts and string-region length
    pdg.extend(blake3::hash(&[]).as_bytes());
    let live_catalog = storage_root.join("leindex.db");
    let db = vacuum_bytes(&live_catalog).unwrap();
    for (kind, payload) in [
        (LayerKind::Db, db),
        (LayerKind::Pdg, pdg),
        (LayerKind::Tfidf, encode_empty_tfidf()),
        (LayerKind::Neural, encode_empty_neural()),
        (LayerKind::Symbols, symbols),
    ] {
        writer.stage(kind, &payload).unwrap();
    }
    writer.publish(1).unwrap();
    Connection::open(live_catalog)
        .unwrap()
        .execute("DELETE FROM intel_nodes", [])
        .unwrap();

    let mut restored = hydrate_generation_instance(dir.path());
    assert!(
        restored
            .pdg()
            .unwrap()
            .find_by_name("legacy_catalog_symbol")
            .is_some()
    );
    let hits = restored
        .search(
            "legacy_catalog_symbol",
            10,
            Some(crate::search::ranking::QueryType::Exact),
        )
        .unwrap();
    assert_eq!(hits[0].symbol_name, "legacy_catalog_symbol");
}

/// D4 parity: the published Pdg layer is the authoritative graph (the SQL
/// catalog no longer holds graph rows after the D5 write flip). The flag-gated
/// read path must hydrate exactly the graph the pipeline published.
#[test]
fn test_layer_hydration_matches_published_graph() {
    let _guard = lock_flag_tests();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture_project(dir.path());
    index_project_fixture(dir.path());
    let storage_root = dir.path().join(".leindex");

    let snapshot = GenerationSnapshot::open(&storage_root).expect("open snapshot");
    let expected = snapshot
        .pdg()
        .expect("published generation must carry a Pdg layer")
        .to_program_dependence_graph()
        .expect("decode published Pdg layer");
    assert!(
        expected.node_count() > 0,
        "published graph must be non-empty"
    );

    set_flag_override_for_test(FeatureFlag::GenerationReaders, true);
    let generation = hydrate_generation_instance(dir.path());
    clear_flag_overrides_for_test();

    assert_eq!(
        String::from_utf8(canonical_pdg(&expected)).unwrap(),
        String::from_utf8(canonical_pdg(generation.pdg().unwrap())).unwrap(),
        "layer-hydrated graph must match the published Pdg layer"
    );
}

/// Step 6 D2 equivalence: restoring the search engine from the generation's
/// Search/Embedder/Tfidf layers must return exactly what rebuilding it from
/// the graph returns. Generation 1 is the pipeline's full publish (carries the
/// optional layers); generation 2 re-publishes only the five core layers, which
/// forces the rebuild-from-graph route. Same queries, same ids, same scores.
#[test]
fn test_layer_search_hydration_matches_graph_rebuild() {
    const CHILD_HOME: &str = "LEINDEX_SELF_TEST_HYDRATION_HOME";
    if let Some(home) = std::env::var_os(CHILD_HOME) {
        assert_eq!(std::env::var_os(LEINDEX_HOME_ENV), Some(home));
        assert_layer_search_hydration_matches_graph_rebuild();
        return;
    }

    // Use a fresh config process for both legs. A writer lock in the parent
    // cannot protect unrelated getenv calls from an in-process set_var.
    let home = tempfile::tempdir().expect("sandbox home");
    let test_name =
        "cli::leindex::generation_read_tests::test_layer_search_hydration_matches_graph_rebuild";
    let child = crate::test_env::run_self_test_with_env(
        test_name,
        &[
            (CHILD_HOME, home.path().as_os_str()),
            (LEINDEX_HOME_ENV, home.path().as_os_str()),
        ],
    );
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && stdout.contains("running 1 test"),
        "isolated hydration comparison did not pass\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&child.stderr)
    );
}

fn assert_layer_search_hydration_matches_graph_rebuild() {
    let _guard = lock_flag_tests();
    let _reset = crate::feature_flags::FlagOverrideReset;
    // Populate the new process's config cache from its empty LEINDEX_HOME,
    // not the host's embedder configuration.
    LeIndexConfig::load_cached();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture_project(dir.path());
    // Publish a TF-IDF-only generation, then restore it with the normal
    // remote preset enabled. A configured endpoint cannot change scores or
    // receive queries until there are persisted vectors it can score.
    set_flag_override_for_test(FeatureFlag::NeuralSearch, false);
    set_flag_override_for_test(FeatureFlag::RemoteEmbeddings, false);
    index_project_fixture(dir.path());
    let storage_root = dir.path().join(".leindex");

    let manifest = read_generation_manifest(
        &storage_root,
        read_current_generation(&storage_root).expect("current generation"),
    )
    .expect("read manifest");
    assert!(
        manifest.layers.contains_key(&LayerKind::Search)
            && manifest.layers.contains_key(&LayerKind::Embedder),
        "the pipeline must publish the Search and Embedder layers"
    );

    set_flag_override_for_test(FeatureFlag::GenerationReaders, true);
    set_flag_override_for_test(FeatureFlag::RemoteEmbeddings, true);
    set_flag_override_for_test(FeatureFlag::NeuralSearch, true);
    #[cfg(feature = "remote-embeddings")]
    assert!(
        LeIndexConfig::load_cached()
            .indexing
            .embeddings
            .resolved_remote()
            .is_some(),
        "the remote route must be available for this regression to exercise it"
    );
    let mut from_layers = hydrate_generation_instance(dir.path());
    assert!(
        from_layers
            .embedder
            .as_ref()
            .is_some_and(|embedder| !embedder.has_neural()),
        "restoring a TF-IDF-only generation must not create the remote client"
    );
    assert!(
        from_layers.search_engine().is_mmap_backed(),
        "search must be restored from the generation layers, not rebuilt"
    );

    let artifact_dir = from_layers
        .generation_snapshot
        .as_ref()
        .unwrap()
        .artifact_dir();
    for artifact in [
        "embeddings.bin",
        "search_snapshot.bin",
        "tfidf_embedder.bin",
    ] {
        assert!(
            !artifact_dir.join(artifact).exists(),
            "native hydrate wrote {artifact}"
        );
    }

    publish_generation_with_invalid_embedder(&storage_root, 2);
    let mut from_invalid_embedder = hydrate_generation_instance(dir.path());
    assert!(
        !from_invalid_embedder.search_engine().is_mmap_backed(),
        "a malformed native embedder must rebuild from the graph"
    );

    publish_live_generation(&storage_root, 3);
    let mut from_rebuild = hydrate_generation_instance(dir.path());
    assert!(
        !from_rebuild.search_engine().is_mmap_backed(),
        "a generation without the optional layers must take the rebuild route"
    );

    let mut compared = 0;
    for query in QUERIES {
        let layered = from_layers.search(query, 10, None).expect("layer search");
        let rebuilt = from_rebuild
            .search(query, 10, None)
            .expect("rebuild search");
        let malformed = from_invalid_embedder
            .search(query, 10, None)
            .expect("invalid embedder rebuild search");
        let project = |results: &[crate::search::search::SearchResult]| {
            results
                .iter()
                .map(|r| (r.node_id.clone(), r.score.overall.to_bits()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            project(&layered),
            project(&rebuilt),
            "layer-restored search diverged from graph rebuild for {query:?}"
        );
        assert_eq!(
            project(&layered),
            project(&malformed),
            "invalid native embedder changed graph rebuild results for {query:?}"
        );
        compared += layered.len();
    }
    assert!(compared > 0, "the comparison must cover real hits");
}

fn publish_generation_with_invalid_embedder(storage: &std::path::Path, generation: u64) {
    let source = GenerationSnapshot::open(storage).expect("read valid generation");
    let cas = Arc::new(Mutex::new(CasStore::open(storage.join("cas")).unwrap()));
    let mut writer = GenerationWriter::new(storage, cas);
    for &kind in source.manifest().layers.keys() {
        let payload = source.layer_bytes(kind).unwrap().unwrap();
        let bytes = if kind == LayerKind::Embedder {
            b"invalid"
        } else {
            payload.as_slice()
        };
        writer.stage(kind, bytes).expect("stage fixture layer");
    }
    writer
        .publish(generation)
        .expect("publish fixture generation");
}

/// No-stall test: a search fired mid-index returns immediately by serving the
/// prior (leased) generation while the writer holds the write lock and is
/// mid-publication of the next generation.
#[test]
fn test_no_stall_read_during_index() {
    let _guard = lock_flag_tests();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture_project(dir.path());
    index_project_fixture(dir.path());
    let storage_root = dir.path().join(".leindex");
    publish_live_generation(&storage_root, 1);

    // Writer: holds the cross-process write lock (flock), stages the next
    // generation's manifest WITHOUT swapping CURRENT (mid-publication), then
    // keeps "indexing" for a while before releasing. The reader below begins
    // only after `tx_mid` signals that gen 2's manifest exists but CURRENT is
    // still gen 1 — i.e. genuinely mid-publication.
    let (tx_mid, rx_mid) = mpsc::channel();
    let writer_storage = storage_root.clone();
    let writer = thread::spawn(move || {
        let _write_lock =
            ProjectWriteLock::acquire_bounded(&writer_storage).expect("acquire write lock");
        // Stage + write manifest for gen 2, but leave CURRENT on gen 1.
        let cas = Arc::new(Mutex::new(
            CasStore::open(writer_storage.join("cas")).expect("open cas"),
        ));
        let mut writer = GenerationWriter::new(&writer_storage, cas);
        let db_bytes = vacuum_bytes(&writer_storage.join("leindex.db")).expect("vacuum");
        writer.stage(LayerKind::Db, &db_bytes).expect("stage db");
        writer
            .stage(LayerKind::Tfidf, &encode_empty_tfidf())
            .expect("stage tfidf");
        writer
            .stage(LayerKind::Neural, &encode_empty_neural())
            .expect("stage neural");
        let conn = Connection::open(writer_storage.join("leindex.db")).expect("open db");
        let pdg_bytes = encode_pdg_layer_v2(&conn).expect("encode pdg");
        let symbols_bytes = encode_symbols_layer(&conn).expect("encode symbols");
        drop(conn);
        writer.stage(LayerKind::Pdg, &pdg_bytes).expect("stage pdg");
        writer
            .stage(LayerKind::Symbols, &symbols_bytes)
            .expect("stage symbols");
        writer
            .publish_manifest_only(2)
            .expect("publish manifest only");
        // Mid-publication: manifest for 2 exists, CURRENT is still 1, writer
        // still holds the write lock. Signal the reader, then keep "indexing"
        // (holding the lock / sleeping) so the reader genuinely overlaps it.
        tx_mid.send(()).expect("signal mid-publication");
        thread::sleep(Duration::from_millis(1500));
    });

    // Reader: a search fired mid-publication must return immediately reading
    // gen 1. It must not wait on the writer's write lock (which is held for
    // the full 1500ms sleep after this signal).
    rx_mid.recv().expect("writer is mid-publication");
    set_flag_override_for_test(FeatureFlag::GenerationReaders, true);
    // Hydration (cold mmap/lease setup) is real work the reader must do
    // regardless of the writer; it is NOT lock contention. The property
    // under test is that the SEARCH does not block on the writer's lock, so
    // hydrate first and time only the search call. The writer sleeps 1500ms
    // after signalling; the search must finish well inside that window.
    let mut reader = hydrate_generation_instance(dir.path());
    let warm_query = reader
        .search("authenticate user", 10, None)
        .expect("warm-up search");
    assert!(!warm_query.is_empty(), "warm-up must return results");
    let started = Instant::now();
    let results = reader
        .search("authenticate user", 10, None)
        .expect("search mid-index");
    let read_elapsed = started.elapsed();
    clear_flag_overrides_for_test();

    assert_eq!(
        read_current_generation(&storage_root),
        Some(1),
        "CURRENT still points to the prior generation during publication"
    );
    assert_eq!(
        reader.generation_snapshot.as_ref().unwrap().generation(),
        1,
        "reader served the prior generation"
    );
    assert!(
        !results.is_empty(),
        "search mid-index must return real results from the prior generation"
    );
    assert!(
        read_elapsed < Duration::from_millis(1500),
        "search mid-index must return immediately (writer holds the lock for 1500ms), \
         took {read_elapsed:?}"
    );
    drop(reader);
    writer.join().expect("writer thread");
}

/// No-writer-contention gate: a flock of concurrent generation readers must
/// not delay publication (the read path never acquires the writer's locks).
///
/// The invariant is STRUCTURAL, and it is proven structurally: while every
/// reader is inside its own hydration/search cycle, `ProjectWriteLock`'s
/// non-blocking acquire must still succeed. A reader that had taken the lock
/// would make that probe fail deterministically, on any machine, under any
/// load — no timing involved. The wall-clock assertion below is only a
/// backstop for a regression that delays the publisher WITHOUT holding the
/// lock.
#[test]
fn test_read_path_no_writer_contention() {
    let _guard = lock_flag_tests();
    let dir = tempfile::tempdir().expect("tempdir");
    write_fixture_project(dir.path());
    index_project_fixture(dir.path());
    let storage_root = dir.path().join(".leindex");
    publish_live_generation(&storage_root, 1);

    // Baseline: the PUBLISHER's own cost with no concurrent readers.
    //
    // Measured three times and reduced to its MAXIMUM, because this bound is
    // compared against another publish: one lucky fast run cannot set a floor
    // that a loaded machine can never reach. The earlier form derived its
    // slack from a READER cycle while charging it to a PUBLISHER measurement,
    // so a fast reader on a slow-to-publish machine produced a bound that
    // could not be met with any amount of correctness.
    let mut t_baseline = Duration::ZERO;
    let mut generation = 1;
    for _ in 0..3 {
        generation += 1;
        let started = Instant::now();
        publish_live_generation(&storage_root, generation);
        t_baseline = t_baseline.max(started.elapsed());
    }
    let served_generation = generation;

    // Solo reader cycle: the yardstick for the reader budget. Fixed wall-clock
    // limits flake on a loaded or slow machine (and a panic while holding the
    // flag lock used to poison it for unrelated tests).
    set_flag_override_for_test(FeatureFlag::GenerationReaders, true);
    let solo = {
        let started = Instant::now();
        let mut idx = hydrate_generation_instance(dir.path());
        idx.search("authenticate user", 10, None)
            .expect("solo reader search");
        started.elapsed()
    };
    let reader_budget = (solo * 25).max(Duration::from_millis(800));
    // Slack scales with the MEASURED publish cost, not with a reader cycle:
    // the publisher's own scheduling and I/O noise is what this bound has to
    // absorb, and the baseline is where that noise was sampled.
    let writer_slack = (t_baseline * 3).max(Duration::from_millis(400));

    // Concurrent: 8 readers each open the leased snapshot and run a search
    // cycle while the writer publishes the next generation.
    let project = dir.path().to_path_buf();
    let in_flight = Arc::new(AtomicUsize::new(0));
    let readers: Vec<_> = (0..8)
        .map(|i| {
            let project = project.clone();
            let storage = storage_root.clone();
            let in_flight = Arc::clone(&in_flight);
            thread::spawn(move || {
                // Every reader must see the current generation's content and
                // complete its search cycle promptly.
                let snapshot = GenerationSnapshot::open(&storage).expect("reader open snapshot");
                assert_eq!(
                    snapshot.generation(),
                    served_generation,
                    "reader must serve the current generation"
                );
                // Signal that this reader is INSIDE its cycle, so the main
                // thread can probe the writer lock while readers are busy.
                in_flight.fetch_add(1, Ordering::SeqCst);
                let started = Instant::now();
                let mut idx = hydrate_generation_instance(&project);
                let results = idx
                    .search("authenticate user", 10, None)
                    .expect("reader search");
                let elapsed = started.elapsed();
                in_flight.fetch_sub(1, Ordering::SeqCst);
                assert!(
                    !results.is_empty(),
                    "reader {i} must get results from the current generation"
                );
                assert!(
                    elapsed < reader_budget,
                    "reader {i} took {elapsed:?} while writer published \
                     (solo {solo:?}, budget {reader_budget:?})"
                );
            })
        })
        .collect();

    // STRUCTURAL PROOF of the invariant the timing bound can only infer: with
    // readers in flight, the writer's cross-process lock is still FREE.
    //
    // `try_acquire` is the same non-blocking `flock(LOCK_EX | LOCK_NB)` the
    // real writer uses, so a reader holding it would answer `None` here — a
    // deterministic failure at any speed, instead of a wall-clock margin that
    // a loaded machine can eat. The wait is bounded so a reader that never
    // starts fails the test rather than hanging it.
    let deadline = Instant::now() + Duration::from_secs(30);
    while in_flight.load(Ordering::SeqCst) == 0 {
        assert!(
            Instant::now() < deadline,
            "no generation reader entered its cycle; the lock probe would prove nothing"
        );
        thread::yield_now();
    }
    for probe in 0..8 {
        let free = ProjectWriteLock::try_acquire(&storage_root)
            .unwrap_or_else(|error| panic!("write-lock probe {probe} errored: {error}"));
        assert!(
            free.is_some(),
            "probe {probe}: a generation reader holds the writer's write lock while \
             {} reader(s) are mid-cycle — the read path must never take it",
            in_flight.load(Ordering::SeqCst)
        );
        drop(free);
    }

    let concurrent = Instant::now();
    generation += 1;
    publish_live_generation(&storage_root, generation);
    let t_concurrent = concurrent.elapsed();

    // Readers must finish while the override is still ON: each reader's
    // hydration consults the flag, so it must not be cleared mid-flight.
    for (i, reader) in readers.into_iter().enumerate() {
        reader
            .join()
            .unwrap_or_else(|_| panic!("reader {i} panicked"));
    }
    clear_flag_overrides_for_test();

    assert!(
        t_concurrent <= t_baseline + writer_slack,
        "concurrent generation readers must not delay writes: baseline {t_baseline:?}, \
         with readers {t_concurrent:?}, allowed slack {writer_slack:?}"
    );
}

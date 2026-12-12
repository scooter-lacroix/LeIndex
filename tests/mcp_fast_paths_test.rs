#![cfg(feature = "cli")]
// The global guard intentionally serializes counter-based async tests; holding
// it across the awaited tool call prevents concurrent tests from corrupting
// the process-wide instrumentation snapshot.
#![allow(clippy::await_holding_lock)]

use leindex::cli::ProjectRegistry;
use leindex::cli::mcp::handlers::all_tool_handlers;
use leindex::cli::mcp::handlers::{FileSummaryHandler, FindHandler, ReadSymbolHandler};
use leindex::cli::mcp::protocol::JsonRpcRequest;
use leindex::cli::mcp::request_meta::{
    NEURAL_REQUESTS, PDG_LOADS, PROJECT_HYDRATIONS, PhaseTimings, WorkBudget,
    collect_request_timings, current_request_timing_sink, record_hydrate_ms, record_neural_ms,
    record_neural_ms_to, record_pdg_ms, reset_path_counters,
};
use leindex::cli::mcp::server::handle_tool_call;
use leindex::search::query_route::{QueryRoute, RequestedMode, classify};
use leindex::storage::Storage;
use leindex::storage::UniqueProjectId;
use leindex::storage::cas::CasStore;
use leindex::storage::generation::GenerationWriter;
use leindex::storage::generation::LayerKind;
use leindex::storage::generation::graph_codec::{
    encode_empty_neural, encode_empty_tfidf, encode_pdg_v2_from_graph,
    encode_symbols_layer_from_graph, vacuum_catalog_bytes,
};
use serde_json::{Value, json};
use std::fs;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;
use tempfile::TempDir;

static COUNTER_TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn counter_test_lock() -> MutexGuard<'static, ()> {
    COUNTER_TEST_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct GitFixture {
    temp: TempDir,
}

impl GitFixture {
    fn new() -> Self {
        let temp = TempDir::new().expect("create git fixture");
        fs::create_dir_all(temp.path().join("src")).expect("create source directory");
        fs::write(
            temp.path().join("src/lib.rs"),
            "pub fn fast_path_marker() -> &'static str { \"FAST_PATH_MARKER\" }\n",
        )
        .expect("write source fixture");

        for args in [
            ["init"].as_slice(),
            ["config", "user.email", "leindex@example.test"].as_slice(),
            ["config", "user.name", "LeIndex Test"].as_slice(),
            ["add", "src/lib.rs"].as_slice(),
            ["commit", "-m", "fixture"].as_slice(),
        ] {
            let output = Command::new("git")
                .args(args)
                .current_dir(temp.path())
                .output()
                .expect("run git for fixture");
            assert!(
                output.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        }

        Self { temp }
    }

    fn project_path(&self) -> String {
        self.temp.path().display().to_string()
    }

    fn source_path(&self) -> String {
        self.temp.path().join("src/lib.rs").display().to_string()
    }
}

fn tool_request(tool_name: &str, arguments: Value) -> JsonRpcRequest {
    serde_json::from_value(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool_name, "arguments": arguments }
    }))
    .expect("build tool request")
}

async fn counters_after_call(tool_name: &str, arguments: Value) -> (u64, u64, u64) {
    let _lock = counter_test_lock();
    counters_after_call_unlocked(tool_name, arguments).await
}

async fn counters_after_call_unlocked(tool_name: &str, arguments: Value) -> (u64, u64, u64) {
    reset_path_counters();
    let registry = Arc::new(ProjectRegistry::new(2));
    let request = tool_request(tool_name, arguments);
    let result = handle_tool_call(&registry, &all_tool_handlers(), &request).await;
    assert!(
        result.is_ok(),
        "{tool_name} must return an MCP response: {result:?}"
    );

    (
        PROJECT_HYDRATIONS.load(Ordering::Relaxed),
        PDG_LOADS.load(Ordering::Relaxed),
        NEURAL_REQUESTS.load(Ordering::Relaxed),
    )
}

async fn current_fast_path_counters(fixture: &GitFixture) -> Vec<(&'static str, (u64, u64, u64))> {
    let _lock = counter_test_lock();
    let project_path = fixture.project_path();
    vec![
        (
            "git-status",
            counters_after_call_unlocked(
                "leindex.git-status",
                json!({ "project_path": project_path }),
            )
            .await,
        ),
        (
            "read-file",
            counters_after_call_unlocked(
                "leindex.read-file",
                json!({
                    "project_path": project_path,
                    "file_path": fixture.source_path(),
                    "include_symbol_map": false,
                }),
            )
            .await,
        ),
        (
            "exact-text-search",
            counters_after_call_unlocked(
                "leindex.text-search",
                json!({
                    "project_path": project_path,
                    "query": "FAST_PATH_MARKER",
                    "case_sensitive": true,
                    "context_lines": 0,
                }),
            )
            .await,
        ),
    ]
}

#[test]
fn test_path_metadata_primitives_are_deterministic() {
    let _lock = counter_test_lock();
    PROJECT_HYDRATIONS.store(7, Ordering::Relaxed);
    PDG_LOADS.store(11, Ordering::Relaxed);
    NEURAL_REQUESTS.store(13, Ordering::Relaxed);
    reset_path_counters();
    assert_eq!(PROJECT_HYDRATIONS.load(Ordering::Relaxed), 0);
    assert_eq!(PDG_LOADS.load(Ordering::Relaxed), 0);
    assert_eq!(NEURAL_REQUESTS.load(Ordering::Relaxed), 0);

    assert!(
        WorkBudget {
            max_latency_ms: 0,
            allow_partial: true,
        }
        .elapsed(Instant::now())
    );
    assert!(
        !WorkBudget {
            max_latency_ms: u64::MAX,
            allow_partial: true,
        }
        .elapsed(Instant::now())
    );
    assert!(
        !WorkBudget {
            max_latency_ms: 0,
            allow_partial: false,
        }
        .elapsed(Instant::now())
    );

    let metadata = serde_json::to_value(PhaseTimings {
        handler_ms: 4,
        transport_queue_ms: 2,
        total_ms: 6,
        ..PhaseTimings::default()
    })
    .expect("serialize phase metadata");
    assert_eq!(metadata["handler_ms"], 4);
    assert_eq!(metadata["transport_queue_ms"], 2);
    assert_eq!(metadata["total_ms"], 6);
    assert_eq!(metadata["hydrate_ms"], json!(0));
    assert_eq!(metadata["neural_ms"], json!(0));
}

#[test]
fn test_exact_route_classifier_is_deterministic() {
    assert_eq!(
        classify("Askpass::new", RequestedMode::Auto),
        QueryRoute::ExactSymbol
    );
    assert_eq!(
        classify("run_installation", RequestedMode::Auto),
        QueryRoute::ExactSymbol
    );
    assert_eq!(
        classify("registry_record", RequestedMode::Exact),
        QueryRoute::ExactText
    );
    assert_eq!(
        classify("how are sudo credentials propagated", RequestedMode::Auto),
        QueryRoute::Semantic
    );
    assert_eq!(
        classify("sudo credential flow", RequestedMode::Deep),
        QueryRoute::DeepPdg
    );
}

#[tokio::test]
async fn test_request_timing_collector_keeps_causal_phase_measurements() {
    let (_, timings) = collect_request_timings(async {
        record_hydrate_ms(7);
        record_pdg_ms(11);
        record_neural_ms(13);
    })
    .await;

    assert_eq!(timings.hydrate_ms, 7);
    assert_eq!(timings.pdg_ms, 11);
    assert_eq!(timings.neural_ms, 13);
}

#[tokio::test]
async fn test_request_timing_collector_accepts_neural_worker_measurements() {
    let (_, timings) = collect_request_timings(async {
        let timing_sink = current_request_timing_sink().expect("request timing sink");
        std::thread::spawn(move || record_neural_ms_to(&timing_sink, 17))
            .join()
            .expect("timing worker");
    })
    .await;

    assert_eq!(timings.neural_ms, 17);
}

#[tokio::test]
async fn test_current_fast_paths_do_not_hydrate_the_project_before_live_reads() {
    let fixture = GitFixture::new();

    for (tool, (hydrations, pdg_loads, neural_requests)) in
        current_fast_path_counters(&fixture).await
    {
        assert_eq!(
            hydrations, 0,
            "{tool} must stay on the live path: {hydrations} hydrations"
        );
        assert_eq!(pdg_loads, 0, "{tool} fixture has no persisted PDG to load");
        assert_eq!(neural_requests, 0, "{tool} must not need neural search");
    }
}

#[tokio::test]
async fn test_live_fast_paths_must_not_hydrate_or_load_search_dependencies() {
    let fixture = GitFixture::new();
    let observed = current_fast_path_counters(&fixture).await;

    assert_eq!(
        observed,
        vec![
            ("git-status", (0, 0, 0)),
            ("read-file", (0, 0, 0)),
            ("exact-text-search", (0, 0, 0)),
        ],
        "Task 2 must move these live paths ahead of ProjectRegistry::get_or_create"
    );
}

#[tokio::test]
async fn test_exact_grep_must_not_request_neural_search() {
    let _lock = counter_test_lock();
    let (_temp, project_path) = catalog_fixture();
    let registry = Arc::new(ProjectRegistry::new(2));

    reset_path_counters();
    let request = tool_request(
        "leindex.grep-symbols",
        json!({
            "project_path": project_path,
            "pattern": "Askpass",
            "mode": "exact",
        }),
    );
    let result = handle_tool_call(&registry, &all_tool_handlers(), &request).await;
    assert!(
        result.is_ok(),
        "exact grep must return an MCP response: {result:?}"
    );
    assert_eq!(PROJECT_HYDRATIONS.load(Ordering::Relaxed), 0);
    assert_eq!(PDG_LOADS.load(Ordering::Relaxed), 0);
    assert_eq!(NEURAL_REQUESTS.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn test_git_status_does_not_hydrate_when_no_generation_is_resident() {
    let fixture = GitFixture::new();
    let counters = counters_after_call(
        "leindex.git-status",
        json!({ "project_path": fixture.project_path() }),
    )
    .await;

    assert_eq!(counters, (0, 0, 0));
}

#[tokio::test]
async fn test_git_status_loads_graph_only_when_there_are_tracked_changes() {
    let _lock = counter_test_lock();
    let fixture = GitFixture::new();
    let project_path = fixture.project_path();
    let root = fixture
        .temp
        .path()
        .canonicalize()
        .expect("canonical fixture");
    fs::write(root.join(".git/info/exclude"), ".leindex/\n").expect("ignore index artifacts");
    ProjectRegistry::new(2)
        .index_project(Some(&project_path), true)
        .await
        .expect("publish index");

    let registry = Arc::new(ProjectRegistry::new(2));
    let handlers = all_tool_handlers();
    for (tool, untracked) in [("leindex.git-status", 0), ("leindex_git", 1)] {
        if untracked > 0 {
            fs::write(root.join("untracked.txt"), "not indexed\n").expect("add untracked file");
        }
        reset_path_counters();
        let request = tool_request(tool, json!({ "project_path": project_path, "tier": "l2" }));
        let response = handle_tool_call(&registry, &handlers, &request)
            .await
            .unwrap();
        assert_eq!(response["isError"], false, "{response}");
        let status: Value = serde_json::from_str(response["content"][0]["text"].as_str().unwrap())
            .expect("git status JSON");
        assert_eq!(status["summary"]["untracked"], untracked);
        assert_eq!(status["changed_symbols"], json!([]));
        assert_eq!(PROJECT_HYDRATIONS.load(Ordering::Relaxed), 0);
        assert_eq!(PDG_LOADS.load(Ordering::Relaxed), 0);
        assert!(registry.try_get_loaded(&root).await.is_none());
    }

    fs::write(
        fixture.source_path(),
        "pub fn fast_path_marker() -> &'static str { \"UPDATED\" }\n",
    )
    .expect("edit tracked source");
    let request = tool_request(
        "leindex_git",
        json!({ "project_path": project_path, "action": "status", "tier": "l2" }),
    );
    let response = handle_tool_call(&registry, &handlers, &request)
        .await
        .unwrap();
    assert_eq!(response["isError"], false, "{response}");
    let status: Value = serde_json::from_str(response["content"][0]["text"].as_str().unwrap())
        .expect("git status JSON");
    assert_eq!(status["summary"]["modified"], 1);
    let symbols = status["changed_symbols"][0]["symbols"]
        .as_array()
        .expect("changed source symbols");
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol["name"] == "fast_path_marker"),
        "{status}"
    );
    assert_eq!(NEURAL_REQUESTS.load(Ordering::Relaxed), 0);
}

fn catalog_fixture() -> (TempDir, std::path::PathBuf) {
    let temp = TempDir::new().expect("create catalog fixture");
    let project = temp.path().join("project");
    let source = project.join("src/lib.rs");
    fs::create_dir_all(source.parent().unwrap()).expect("create catalog source directory");
    fs::write(&source, "pub struct Askpass;\n").expect("write catalog source");
    fs::write(temp.path().join("outside.rs"), "pub struct Outside;\n")
        .expect("write outside fixture");

    let canonical_project = project.canonicalize().expect("canonical project");
    let canonical_source = source.canonicalize().expect("canonical source");
    let storage_dir = project.join(".leindex");
    fs::create_dir_all(&storage_dir).expect("create catalog storage directory");
    let db_path = storage_dir.join("leindex.db");
    let storage = Storage::open(&db_path).expect("open catalog storage");
    let metadata_id = UniqueProjectId::generate(&canonical_project, &[]);
    storage
        .store_project_metadata(&metadata_id, &canonical_project)
        .expect("store catalog metadata");
    let project_id = "project".to_string();
    // Post-flip the symbol find path reads the generation's Pdg layer (the
    // catalog no longer carries graph rows), so seed a graph + published
    // generation instead of a raw intel_nodes row.
    let mut pdg = leindex::graph::pdg::ProgramDependenceGraph::new();
    pdg.add_node(leindex::graph::pdg::Node {
        id: "src/lib.rs:Askpass".to_string(),
        node_type: leindex::graph::pdg::NodeType::Class,
        name: "Askpass".to_string(),
        file_path: std::sync::Arc::from(canonical_source.display().to_string().as_str()),
        byte_range: (0, 19),
        complexity: 1,
        language: "rust".to_string(),
    });
    let cas = Arc::new(std::sync::Mutex::new(
        CasStore::open(storage_dir.join("cas")).expect("open fixture cas"),
    ));
    let mut writer = GenerationWriter::new(&storage_dir, cas);
    let (pdg_bytes, _) = encode_pdg_v2_from_graph(&pdg).expect("encode fixture pdg");
    writer
        .stage(LayerKind::Pdg, &pdg_bytes)
        .expect("stage fixture pdg");
    let symbols_bytes = encode_symbols_layer_from_graph(&pdg).expect("encode fixture symbols");
    writer
        .stage(LayerKind::Symbols, &symbols_bytes)
        .expect("stage fixture symbols");
    writer
        .stage(LayerKind::Tfidf, &encode_empty_tfidf())
        .expect("stage fixture tfidf");
    writer
        .stage(LayerKind::Neural, &encode_empty_neural())
        .expect("stage fixture neural");
    let db_bytes = vacuum_catalog_bytes(&db_path).expect("vacuum fixture catalog");
    writer
        .stage(LayerKind::Db, &db_bytes)
        .expect("stage fixture db");
    writer.publish(1).expect("publish fixture generation");
    storage
        .conn()
        .execute(
            "INSERT INTO indexed_files (file_path, project_id, file_hash, last_indexed) VALUES (?1, ?2, ?3, 0)",
            rusqlite::params![
                canonical_source.display().to_string(),
                project_id,
                blake3::hash(&fs::read(&canonical_source).expect("read fixture source")).to_hex().to_string(),
            ],
        )
        .expect("store catalog file hash");

    (temp, canonical_project)
}

#[tokio::test]
async fn test_canonical_path_read_symbol_uses_the_same_catalog_key() {
    let _lock = counter_test_lock();
    let (_temp, project) = catalog_fixture();
    let registry = Arc::new(ProjectRegistry::new(2));
    let absolute_path = project.join("src/lib.rs");
    reset_path_counters();

    for file_path in [
        absolute_path.display().to_string(),
        "src/lib.rs".to_string(),
        "src/../src/lib.rs".to_string(),
    ] {
        let response = ReadSymbolHandler
            .execute(
                &registry,
                json!({
                    "project_path": project,
                    "file_path": file_path,
                    "symbol": "Askpass",
                }),
            )
            .await
            .expect("catalog read-symbol response");
        assert_eq!(response["symbol"], "Askpass");
        assert_eq!(response["symbol_index_miss"], false);
        assert_eq!(response["source_freshness"], "live");
        assert_eq!(response["pdg_status"], "not_loaded");
    }
    assert_eq!(NEURAL_REQUESTS.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn test_default_project_symbol_find_does_not_hydrate() {
    let _lock = counter_test_lock();
    let (_temp, project) = catalog_fixture();
    let registry = Arc::new(ProjectRegistry::new(2));
    registry.set_default_path(project).await;
    reset_path_counters();

    let response = FindHandler
        .execute(
            &registry,
            json!({
                "pattern": "Askpass",
                "target": "symbols",
                "kind": "class",
                "scope": "src",
                "limit": 1,
                "offset": 0,
            }),
        )
        .await
        .expect("default project symbol find response");

    assert_eq!(response["symbols"][0]["name"], "Askpass");
    assert_eq!(response["symbols"][0]["kind"], "class");
    assert_eq!(response["symbols"][0]["file"], "src/lib.rs");
    assert_eq!(response["symbols"][0]["line"], 1);
    assert_eq!(PROJECT_HYDRATIONS.load(Ordering::Relaxed), 0);
    assert_eq!(PDG_LOADS.load(Ordering::Relaxed), 0);
    assert_eq!(NEURAL_REQUESTS.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn test_canonical_path_read_symbol_rejects_files_outside_the_project() {
    let (_temp, project) = catalog_fixture();
    let registry = Arc::new(ProjectRegistry::new(2));
    let error = ReadSymbolHandler
        .execute(
            &registry,
            json!({
                "project_path": project,
                "file_path": "../outside.rs",
                "symbol": "Outside",
            }),
        )
        .await
        .expect_err("outside path must be rejected");
    assert!(error.to_string().contains("outside the project boundary"));
}

#[tokio::test]
async fn test_catalog_rows_cannot_escape_the_live_project_root() {
    let (_temp, project) = catalog_fixture();
    let outside = project.parent().unwrap().join("outside.rs");
    let db_path = project.join(".leindex/leindex.db");
    let storage = Storage::open(&db_path).expect("open catalog storage");
    let project_id: String = storage
        .conn()
        .query_row(
            "SELECT unique_project_id FROM project_metadata",
            [],
            |row| row.get(0),
        )
        .expect("catalog project id");
    storage
        .conn()
        .execute(
            "INSERT INTO intel_nodes (project_id, file_path, node_id, symbol_name, qualified_name, language, node_type, content_hash, byte_range_start, byte_range_end, created_at, updated_at) VALUES (?1, ?2, 'outside:Escape', 'Escape', 'Escape', 'rust', 'class', 'outside', 0, 19, 0, 0)",
            rusqlite::params![project_id, outside.display().to_string()],
        )
        .expect("store malicious catalog row");

    let error = ReadSymbolHandler
        .execute(
            &Arc::new(ProjectRegistry::new(2)),
            json!({ "project_path": project, "symbol": "Escape" }),
        )
        .await
        .expect_err("catalog path outside root must be rejected");
    assert!(error.to_string().contains("outside the project boundary"));
}

#[tokio::test]
async fn test_default_project_catalog_reads_do_not_hydrate() {
    let _lock = counter_test_lock();
    let (_temp, project) = catalog_fixture();
    let registry = Arc::new(ProjectRegistry::new(2));
    registry.set_default_path(project).await;
    reset_path_counters();
    let response = ReadSymbolHandler
        .execute(
            &registry,
            json!({ "file_path": "src/lib.rs", "symbol": "Askpass" }),
        )
        .await
        .expect("default project catalog response");
    assert_eq!(response["symbol"], "Askpass");
    assert_eq!(PROJECT_HYDRATIONS.load(Ordering::Relaxed), 0);
    assert_eq!(PDG_LOADS.load(Ordering::Relaxed), 0);
    assert_eq!(NEURAL_REQUESTS.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn test_stale_catalog_symbol_uses_live_parser_without_hydration() {
    let _lock = counter_test_lock();
    let (_temp, project) = catalog_fixture();
    fs::write(
        project.join("src/lib.rs"),
        "pub struct Askpass;\npub fn live_marker() {}\n",
    )
    .expect("make catalog source stale");
    reset_path_counters();
    let response = ReadSymbolHandler
        .execute(
            &Arc::new(ProjectRegistry::new(2)),
            json!({
                "project_path": project,
                "file_path": "src/lib.rs",
                "symbol": "Askpass",
                "include_dependencies": true,
            }),
        )
        .await
        .expect("live parser response");
    assert_eq!(response["symbol"], "Askpass");
    assert_eq!(response["symbol_index_miss"], true);
    assert_eq!(response["pdg_status"], "stale");
    assert!(response["dependencies"].as_array().unwrap().is_empty());
    assert_eq!(PROJECT_HYDRATIONS.load(Ordering::Relaxed), 0);
    assert_eq!(PDG_LOADS.load(Ordering::Relaxed), 0);
    assert_eq!(NEURAL_REQUESTS.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn test_stale_unscoped_catalog_symbol_uses_its_validated_candidate() {
    let _lock = counter_test_lock();
    let (_temp, project) = catalog_fixture();
    fs::write(
        project.join("src/lib.rs"),
        "pub struct Askpass;\npub fn live_marker() {}\n",
    )
    .expect("make catalog source stale");
    reset_path_counters();
    let response = ReadSymbolHandler
        .execute(
            &Arc::new(ProjectRegistry::new(2)),
            json!({ "project_path": project, "symbol": "Askpass" }),
        )
        .await
        .expect("unscoped live parser response");
    assert_eq!(response["symbol"], "Askpass");
    assert_eq!(response["symbol_index_miss"], true);
    assert_eq!(PROJECT_HYDRATIONS.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn test_catalog_miss_read_symbol_uses_unscoped_live_inventory_without_hydration() {
    let _lock = counter_test_lock();
    let (_temp, project) = catalog_fixture();
    fs::write(
        project.join("src/lib.rs"),
        "pub struct Askpass;\npub fn live_marker() {}\n",
    )
    .expect("add symbol absent from catalog");
    reset_path_counters();

    let response = ReadSymbolHandler
        .execute(
            &Arc::new(ProjectRegistry::new(2)),
            json!({ "project_path": project, "symbol": "live_marker" }),
        )
        .await
        .expect("unscoped live inventory response");

    assert_eq!(response["symbol"], "live_marker");
    assert_eq!(response["source"], "pub fn live_marker() {}");
    assert_eq!(response["symbol_index_miss"], true);
    assert_eq!(PROJECT_HYDRATIONS.load(Ordering::Relaxed), 0);
    assert_eq!(PDG_LOADS.load(Ordering::Relaxed), 0);
    assert_eq!(NEURAL_REQUESTS.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn test_stale_catalog_file_summary_does_not_attach_stale_pdg_relations() {
    let _lock = counter_test_lock();
    let (_temp, project) = catalog_fixture();
    fs::write(
        project.join("src/lib.rs"),
        "pub struct Askpass;\npub fn live_marker() {}\n",
    )
    .expect("make catalog source stale");
    let response = FileSummaryHandler
        .execute(
            &Arc::new(ProjectRegistry::new(2)),
            json!({
                "project_path": project,
                "file_path": "src/lib.rs",
            }),
        )
        .await
        .expect("stale file summary response");
    assert_eq!(response["pdg_status"], "stale");
    assert_eq!(response["retrieval"]["partial"], true);
    assert!(
        response["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .any(|symbol| { symbol["name"] == "live_marker" })
    );
}

#[tokio::test]
async fn test_find_sees_edits_made_after_indexing_without_hydration() {
    let _lock = counter_test_lock();
    let (_temp, project) = catalog_fixture();
    fs::write(
        project.join("src/lib.rs"),
        "pub struct Askpass;\npub fn live_marker() {}\n",
    )
    .expect("make catalog source stale");
    reset_path_counters();
    let response = FindHandler
        .execute(
            &Arc::new(ProjectRegistry::new(2)),
            json!({
                "project_path": project,
                "pattern": "live_marker",
            }),
        )
        .await
        .expect("live find response");
    assert_eq!(response["files"][0]["file"], "src/lib.rs");
    assert_eq!(response["files"][0]["hits"][0]["line"], 2);
    assert_eq!(PROJECT_HYDRATIONS.load(Ordering::Relaxed), 0);
    assert_eq!(PDG_LOADS.load(Ordering::Relaxed), 0);
    assert_eq!(NEURAL_REQUESTS.load(Ordering::Relaxed), 0);
}

/// Every `leindex_analyze` branch must be reachable end to end: resolution is
/// well covered, but resolution alone would not notice a branch that resolves
/// to a handler which then rejects its own arguments at dispatch time.
///
/// `deep` is deliberately absent — it needs a semantic search path and opts
/// out of no-indexing, so it is covered by the phase/search suites instead.
#[tokio::test]
async fn test_analyze_router_branches_dispatch_end_to_end() {
    let _lock = counter_test_lock();
    let temp = TempDir::new().expect("create analyze fixture");
    let project = temp.path().join("project");
    fs::create_dir_all(project.join("src")).expect("create analyze source dir");
    fs::write(project.join("src/lib.rs"), "pub struct Askpass;\n").expect("write analyze source");
    let project_path = project.display().to_string();

    // `diagnostics` returns a status report for an unindexed project rather
    // than failing (it must not auto-index on the diagnostics path).
    let response = handle_tool_call(
        &Arc::new(ProjectRegistry::new(2)),
        &all_tool_handlers(),
        &tool_request(
            "leindex_analyze",
            json!({ "mode": "diagnostics", "project_path": project_path }),
        ),
    )
    .await
    .expect("diagnostics branch must dispatch");
    let text = tool_text(&response);
    assert!(
        text.contains("Diagnostics") && text.contains("Indexed files:"),
        "diagnostics branch returned an unexpected payload: {text}"
    );

    // `phase` on one cheap phase with the budget gate wide open. It analyses
    // only the fixture tree, so this stays a fast, exact check that the
    // branch's own arguments survive the router.
    let response = handle_tool_call(
        &Arc::new(ProjectRegistry::new(2)),
        &all_tool_handlers(),
        &tool_request(
            "leindex_analyze",
            json!({
                "mode": "phase",
                "phase": 1,
                "project_path": project_path,
                "max_latency_ms": 120_000u64,
            }),
        ),
    )
    .await
    .expect("phase branch must dispatch");
    let text = tool_text(&response);
    assert!(
        text.contains("phases=[1]"),
        "phase branch did not report running only phase 1: {text}"
    );
    assert!(
        !text.contains("INCOMPLETE"),
        "a generous budget must not truncate the run: {text}"
    );
}

/// The rendered text of an MCP tool result — what a model actually reads.
fn tool_text(response: &Value) -> String {
    response["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

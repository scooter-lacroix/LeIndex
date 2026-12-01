use super::*;
use crate::cli::mcp::output::trim::trim_search;

fn v(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

/// The impact line must not report the traversal CAP as a measurement.
///
/// The forward-impact traversal stops at 500 nodes, so a bare
/// "500 affected symbols" reads as a precise answer when it is only a floor.
/// The handlers now report `affected_symbols_capped`, and the renderer has to
/// say so.
#[test]
fn test_render_git_impact_says_capped_instead_of_a_bare_count() {
    let capped = v(r#"{
            "impact_summary": {
                "total_affected_symbols": 500,
                "affected_symbols_capped": true,
                "affected_files": ["a.rs", "b.rs"]
            }
        }"#);
    let s = render_git_status(&capped, false);
    assert!(s.contains("500+"), "the count must read as a floor: {s}");
    assert!(s.contains("capped"), "the cap must be stated: {s}");

    let exact = v(r#"{
            "impact_summary": {
                "total_affected_symbols": 7,
                "affected_symbols_capped": false,
                "affected_files": ["a.rs"]
            }
        }"#);
    let s = render_git_status(&exact, false);
    assert!(s.contains("7 affected symbols"), "unexpected line: {s}");
    assert!(
        !s.contains("capped"),
        "an uncapped count must not mention a cap: {s}"
    );
}

/// PDG enrichment status must come from the field the handlers actually emit.
///
/// Regression: the renderer read `data["pdg_enrichment"]["available"]`, which
/// NOTHING emits — both git handlers write a plain `pdg_status` string — so the
/// enrichment line never rendered for any real response.
#[test]
fn test_render_git_pdg_enrichment_reads_pdg_status() {
    let fresh = v(r#"{ "pdg_status": "fresh" }"#);
    let s = render_git_status(&fresh, false);
    assert!(s.contains("PDG Enrichment"), "missing section: {s}");
    assert!(s.contains("fresh"), "missing status: {s}");

    // A failure carries its reason.
    let failed = v(r#"{ "pdg_status": "failed", "pdg_error": "no nodes" }"#);
    let s = render_git_status(&failed, false);
    assert!(s.contains("failed"), "missing status: {s}");
    assert!(s.contains("no nodes"), "missing reason: {s}");
}

/// The enrichment line must survive the transport, not just a direct render.
///
/// Regression: `render_git_status` was fixed to read `pdg_status`, but
/// `trim_git_status` — which runs on every payload the MCP transport hands to
/// the model — preserved the phantom `pdg_enrichment` object and dropped
/// `pdg_status`. The renderer therefore still saw "field absent" in production
/// while its own unit test, which fed the renderer directly, passed. This test
/// goes through the real entry point so the two halves cannot drift apart again.
#[test]
fn test_pdg_enrichment_line_survives_the_transport_trim() {
    use crate::cli::mcp::output::trim::trim_llm_payload;
    let raw = v(r#"{
            "is_git_repo": true,
            "branch": "main",
            "summary": {"modified": 1, "staged": 0, "untracked": 0},
            "modified_files": ["src/main.rs"],
            "staged_files": [],
            "untracked_files": [],
            "changed_symbols": [],
            "pdg_status": "fresh",
            "impact_summary": {"total_affected_symbols": 3, "pdg_enriched": true}
        }"#);
    let trimmed = trim_llm_payload("leindex_git_status", &raw);
    assert_eq!(trimmed["pdg_status"], "fresh", "trim dropped it: {trimmed}");
    let s = render_git_status(&trimmed, false);
    assert!(
        s.contains("PDG Enrichment"),
        "the enrichment line vanishes on the transport path: {s}"
    );
}

/// The alternate lookup bodies must be RENDERED, not just trimmed through.
///
/// `kind:"construct"` / `kind:"match"` answer with `sites`, and
/// `kind:"tests"` answers with test targets carrying the exact command that
/// runs each one. The renderer used to read only the relations shape, so those
/// kinds printed symbol/file/source and none of the actual answer. This goes
/// through the transport entry point, so a trim regression fails here too.
#[test]
fn test_render_symbol_lookup_renders_usage_sites_and_test_commands() {
    use crate::cli::mcp::output::trim::trim_llm_payload;
    let args = v(r#"{"symbol": "Shade"}"#);

    let construct = trim_llm_payload(
        "leindex_symbol_lookup",
        &v(r#"{
            "symbol": "Shade",
            "file": "src/shade.rs",
            "kind": "construct",
            "sites": [{"file": "src/a.rs", "line": 7, "site_line": "Shade::Dark { value: 1 }", "form": "struct literal", "enclosing": "build"}],
            "sites_total": 1,
            "sites_truncated": false
        }"#),
    );
    let s = render_tool_output("leindex.symbol-lookup", &construct, &args);
    assert!(s.contains("src/a.rs:7"), "usage site location missing: {s}");
    assert!(s.contains("struct literal"), "site form missing: {s}");
    assert!(s.contains("(in build)"), "enclosing fn missing: {s}");

    let tests = trim_llm_payload(
        "leindex_symbol_lookup",
        &v(r#"{
            "symbol": "helper",
            "file": "src/lib.rs",
            "kind": "tests",
            "tests": [{"name": "test_helper", "file": "tests/h_test.rs", "type": "test", "call_depth": 1, "evidence": "direct call", "command": "cargo test --test h_test test_helper"}],
            "tests_total": 1,
            "tests_truncated": false
        }"#),
    );
    let s = render_tool_output("leindex.symbol-lookup", &tests, &args);
    assert!(s.contains("test_helper"), "test name missing: {s}");
    assert!(
        s.contains("cargo test --test h_test test_helper"),
        "the executable command must be rendered: {s}"
    );
}

#[test]
fn test_render_symbol_lookup_discloses_ambiguous_pytest_candidates() {
    use crate::cli::mcp::output::trim::trim_llm_payload;
    let raw = v(r#"{
        "symbol": "helper",
        "file": "src/lib.rs",
        "kind": "tests",
        "tests": [{
            "name": "test_shared",
            "file": "tests/test_shared.py",
            "command_unavailable": "ambiguous pytest node ID",
            "pytest_candidates": ["tests/test_shared.py::TestA::test_shared", "tests/test_shared.py::TestB::test_shared"]
        }]
    }"#);
    let tests = trim_llm_payload("leindex_symbol_lookup", &raw);
    let rendered = render_tool_output(
        "leindex.symbol-lookup",
        &tests,
        &v(r#"{"symbol":"helper"}"#),
    );
    assert!(
        rendered.contains("No exact command: ambiguous pytest node ID"),
        "{rendered}"
    );
    assert!(
        rendered.contains("tests/test_shared.py::TestA::test_shared"),
        "{rendered}"
    );
    assert!(
        rendered.contains("tests/test_shared.py::TestB::test_shared"),
        "{rendered}"
    );
}

/// The renderer must not impose a SECOND cap under the producer's.
///
/// `sites_truncated` is the producer's contract and the producer already fits
/// the list inside the response budget. A renderer-side `take(10)` dropped the
/// eleventh site while the heading still said eleven, so the answer read as
/// complete when it was short by one.
#[test]
fn test_render_usage_sites_prints_every_budgeted_site() {
    let sites: Vec<String> = (1..=11)
        .map(|i| format!("{{\"file\": \"src/s{i}.rs\", \"line\": {i}, \"site_line\": \"Shade {{ }}\", \"form\": \"struct literal\"}}"))
        .collect();
    let data = v(&format!(
        "{{\"symbol\": \"Shade\", \"file\": \"src/shade.rs\", \"kind\": \"construct\", \
          \"sites\": [{}], \"sites_total\": 11, \"sites_truncated\": false}}",
        sites.join(",")
    ));
    let s = render_tool_output("leindex.symbol-lookup", &data, &v(r#"{"symbol":"Shade"}"#));
    assert!(s.contains("(11)"), "the heading counts eleven: {s}");
    for i in 1..=11 {
        assert!(
            s.contains(&format!("src/s{i}.rs:{i}")),
            "site {i} was dropped from the render: {s}"
        );
    }
}

/// …and the same for the §6.4 tests body, whose producer reports six.
#[test]
fn test_render_test_targets_prints_every_budgeted_entry() {
    let entries: Vec<String> = (1..=6)
        .map(|i| format!("{{\"name\": \"test_{i}\", \"file\": \"tests/t{i}.rs\", \"command\": \"cargo test test_{i}\"}}"))
        .collect();
    let data = v(&format!(
        "{{\"symbol\": \"helper\", \"file\": \"src/lib.rs\", \"kind\": \"tests\", \
          \"tests\": [{}], \"tests_total\": 6, \"tests_truncated\": false}}",
        entries.join(",")
    ));
    let s = render_tool_output("leindex.symbol-lookup", &data, &v(r#"{"symbol":"helper"}"#));
    assert!(s.contains("(6)"), "the heading counts six: {s}");
    for i in 1..=6 {
        assert!(
            s.contains(&format!("cargo test test_{i}")),
            "test target {i} was dropped from the render: {s}"
        );
    }
}

#[test]
fn test_render_empty_partial_usage_scan_does_not_claim_no_matches() {
    use crate::cli::mcp::output::trim::trim_llm_payload;
    let data = v(r#"{
        "symbol": "Foo", "kind": "construct", "sites": [],
        "sites_total": 0, "sites_truncated": true, "sites_scan_incomplete": true
    }"#);
    let data = trim_llm_payload("leindex_symbol_lookup", &data);
    let text = render_tool_output("leindex.symbol-lookup", &data, &v(r#"{"symbol":"Foo"}"#));
    assert!(text.contains("scan incomplete, 0 found so far"), "{text}");
}

/// A budget-page of callers must tell the client how to fetch the rest.
///
/// The handler pages the list and reports `callers_total` +
/// `callers_next_offset`, and documents `caller_offset` as the way to continue.
/// The renderer printed the page with no total and no next-page instruction, so
/// a partial list read as the complete set and the continuation argument was
/// unreachable from the output that described it.
#[test]
fn test_render_callers_print_the_continuation_offset() {
    let data = v(r#"{
            "symbol": "hub",
            "type": "function",
            "file": "src/hub.rs",
            "callers": [{"name": "a", "file": "src/a.rs"}, {"name": "b", "file": "src/b.rs"}],
            "callers_total": 9,
            "callers_next_offset": 2,
            "callers_truncated": true,
            "callees": [],
            "callees_truncated": false
        }"#);
    let s = render_tool_output("leindex.symbol-lookup", &data, &v(r#"{"symbol":"hub"}"#));
    assert!(s.contains("a"), "callers must render: {s}");
    assert!(
        s.contains("showing 2 of 9"),
        "the page size and the total must both be stated: {s}"
    );
    assert!(
        s.contains("caller_offset=2"),
        "the continuation argument must be spelled out: {s}"
    );
}

/// `tests_truncated` must disclose the producer's total, like the usage-site
/// notice does. "(truncated)" alone leaves the client unable to tell a budgeted
/// list from a short one.
#[test]
fn test_render_truncated_tests_state_the_total() {
    let data = v(r#"{
            "symbol": "helper",
            "file": "src/lib.rs",
            "kind": "tests",
            "tests": [{"name": "test_a", "file": "tests/a.rs", "command": "cargo test test_a"}],
            "tests_total": 40,
            "tests_truncated": true
        }"#);
    let s = render_tool_output("leindex.symbol-lookup", &data, &v(r#"{"symbol":"helper"}"#));
    assert!(
        s.contains("(truncated, 40 total)"),
        "the truncation notice must state the producer total: {s}"
    );
}

/// A truncated list with NO continuation handle must say so, not imply the rest
/// is retrievable. The producer pages only callers; there is no
/// `callees_next_offset` in the handler at all.
#[test]
fn test_render_truncated_list_without_a_handle_is_honest_about_it() {
    let data = v(r#"{
            "symbol": "hub",
            "type": "function",
            "file": "src/hub.rs",
            "callers": [],
            "callees": [{"name": "a", "file": "src/a.rs"}],
            "callees_truncated": true
        }"#);
    let s = render_tool_output("leindex.symbol-lookup", &data, &v(r#"{"symbol":"hub"}"#));
    assert!(
        s.contains("no continuation handle"),
        "the notice must not promise a continuation that does not exist: {s}"
    );
    assert!(
        !s.contains("caller_offset"),
        "no offset may be invented for a callee page: {s}"
    );
}

/// Phase 4 states the producer's full hotspot count while printing only the
/// ranked top five. Without a label the numbered rows read as the whole set,
/// so the sample must announce itself.
#[test]
fn test_render_phase_hotspots_label_the_ranked_sample() {
    let hotspots: Vec<String> = (1..=9)
        .map(|i| format!("{{\"node_id\": \"hot_{i}\", \"score\": 0.{i}, \"complexity\": {i}}}"))
        .collect();
    let data = v(&format!(
        "{{\"phase4\": {{\"hotspots\": [{}]}}}}",
        hotspots.join(",")
    ));
    let s = render_phase_section(&data, 4, false);
    assert!(
        s.contains("9 hotspots"),
        "the full count must be stated: {s}"
    );
    assert!(
        s.contains("(top 5 by score)"),
        "the printed rows must be labelled a ranked sample: {s}"
    );
    assert!(
        s.contains("hot_5") && !s.contains("hot_6"),
        "exactly the top five rows are printed: {s}"
    );
}

/// …and when every hotspot fits, no sample label appears — there is nothing
/// withheld to disclose.
#[test]
fn test_render_phase_hotspots_do_not_label_a_complete_list() {
    let hotspots: Vec<String> = (1..=3)
        .map(|i| format!("{{\"node_id\": \"hot_{i}\", \"score\": 0.{i}, \"complexity\": {i}}}"))
        .collect();
    let data = v(&format!(
        "{{\"phase4\": {{\"hotspots\": [{}]}}}}",
        hotspots.join(",")
    ));
    let s = render_phase_section(&data, 4, false);
    assert!(s.contains("3 hotspots"), "{s}");
    assert!(
        !s.contains("by score"),
        "a complete list must not claim to be a sample: {s}"
    );
    assert!(s.contains("hot_3"), "all rows print: {s}");
}

#[test]
fn test_render_tree_basic() {
    let tree = v(r#"[
            {"name": "src", "type": "directory", "children": [
                {"name": "main.rs", "type": "file", "symbol_count": 5, "children": []},
                {"name": "lib.rs", "type": "file", "symbol_count": 12, "children": []}
            ]}
        ]"#);
    let s = render_tree(tree.as_array().unwrap(), false);
    assert!(s.contains("src"), "root dir name missing: {}", s);
    assert!(s.contains("main.rs"), "child file missing: {}", s);
    assert!(s.contains("lib.rs"), "child file missing: {}", s);
    // Directory connector at root
    assert!(s.contains("├──"), "missing connector: {}", s);
}

#[test]
fn test_build_tree_preserves_child_names() {
    // Regression: each nested directory's `name` field must equal
    // its own path segment, not the parent's. Otherwise the tree
    // renderer shows duplicated labels like "src → src → main.rs"
    // for any multi-level path.
    let files = v(r#"[
            {"relative_path": "src/cli/main.rs"},
            {"relative_path": "src/cli/sub/lib.rs"},
            {"relative_path": "tests/integration.rs"}
        ]"#);
    let tree = build_tree_from_files(files.as_array().unwrap());
    // The top-level must be src + tests.
    let names: Vec<String> = tree
        .iter()
        .map(|n| {
            n.get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        })
        .collect();
    assert_eq!(names, vec!["src", "tests"]);
    // Inside `src`, the child directory must be `cli` (not `src`).
    let src = tree.iter().find(|n| n["name"] == "src").unwrap();
    let src_children = src.get("children").and_then(|v| v.as_array()).unwrap();
    let src_child_names: Vec<String> = src_children
        .iter()
        .map(|n| {
            n.get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        })
        .collect();
    assert_eq!(src_child_names, vec!["cli"]);
    // Inside `cli`, the grandchild directory must be `sub`.
    let cli = src_children.iter().find(|n| n["name"] == "cli").unwrap();
    let cli_children = cli.get("children").and_then(|v| v.as_array()).unwrap();
    let cli_child_names: Vec<String> = cli_children
        .iter()
        .map(|n| {
            n.get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        })
        .collect();
    assert_eq!(cli_child_names, vec!["main.rs", "sub"]);
}

#[test]
fn test_render_tree_indents_children() {
    let tree = v(r#"[
            {"name": "src", "type": "directory", "children": [
                {"name": "a.rs", "type": "file", "symbol_count": 1, "children": []}
            ]},
            {"name": "tests", "type": "directory", "children": [
                {"name": "b.rs", "type": "file", "symbol_count": 1, "children": []}
            ]}
        ]"#);
    let s = render_tree(tree.as_array().unwrap(), false);
    // Both files appear, one per root child.
    assert!(s.contains("a.rs"));
    assert!(s.contains("b.rs"));
    // `src` is the first root child so it has a `│` continuation
    // (its sibling follows), and `tests` is the last so it has a
    // trailing space indent.
    let lines: Vec<&str> = s.lines().collect();
    // The first file line should sit under `src` with a `│` prefix.
    let a_line = lines.iter().find(|l| l.contains("a.rs")).unwrap();
    assert!(
        a_line.contains("│   └──"),
        "a.rs should be under 'src' with continuation: {:?}",
        a_line
    );
    // The second file line should sit under `tests` with a space
    // prefix (no continuation since tests is the last root child).
    let b_line = lines.iter().find(|l| l.contains("b.rs")).unwrap();
    assert!(
        b_line.starts_with("    └──"),
        "b.rs should be under 'tests' with space indent: {:?}",
        b_line
    );
}

#[test]
fn test_render_tool_output_dispatches_by_name() {
    let args = v(r#"{"query": "foo", "top_k": 1}"#);
    // Search payload (using trimmed form so the renderer sees what
    // the LLM would see).
    let search_data = trim_search(&v(
        r#"{"results": [{"file_path": "/p.rs", "symbol_name": "f", "score": {"overall": 0.5}}]}"#,
    ));
    let s = render_tool_output("leindex.search", &search_data, &args);
    assert!(s.contains("Search: \"foo\""), "got: {}", s);
    assert!(s.contains("/p.rs"), "got: {}", s);
}

#[test]
fn test_render_search_uses_snippet_field() {
    // Regression: when the trimmed payload only has `snippet` (no
    // `signature` or `context`), the search renderer should still
    // surface a preview line.
    let args = v(r#"{"query": "foo", "top_k": 1}"#);
    let payload = v(r#"{
            "count": 1,
            "results": [{
                "file_path": "/p.rs",
                "symbol": "main",
                "symbol_type": "function",
                "score": 0.9,
                "snippet": "fn main() { return 0; }"
            }]
        }"#);
    let s = render_tool_output("leindex.search", &payload, &args);
    assert!(s.contains("/p.rs"), "got: {}", s);
    assert!(s.contains("fn main()"), "snippet preview missing: {}", s);
}

#[test]
fn test_render_tool_output_falls_back_to_pretty_json() {
    let data = v(r#"{"custom_field": 42, "items": [1, 2, 3]}"#);
    let s = render_tool_output("leindex.unknown_tool", &data, &Value::Null);
    // Default renderer emits pretty JSON
    assert!(s.contains("\"custom_field\""));
    assert!(s.contains("42"));
}

#[test]
fn test_render_search_signature_empty_falls_through_to_snippet() {
    // Regression: a populated-but-empty `signature` must not
    // block the fallback chain — a real `snippet` is still
    // printed instead of leaving the result blank.
    let args = v(r#"{"query": "foo", "top_k": 1}"#);
    let payload = v(r#"{
            "count": 1,
            "results": [{
                "file_path": "/p.rs",
                "symbol": "main",
                "symbol_type": "function",
                "score": 0.9,
                "signature": "   ",
                "snippet": "fn main() { return 0; }"
            }]
        }"#);
    let s = render_tool_output("leindex.search", &payload, &args);
    assert!(
        s.contains("fn main()"),
        "snippet must print when signature is empty: {}",
        s
    );
}

#[test]
fn test_render_context_reads_from_results_anchor() {
    // Regression: `ContextHandler` returns an `AnalysisResult`
    // whose expanded PDG text is in `context` and whose anchor
    // node lives in `results[0]`. The CLI must surface both.
    let args = v(r#"{"node_id": "main"}"#);
    let payload = v(r#"{
            "query": "Context for main",
            "results": [{
                "rank": 1,
                "node_id": "src/main.rs:main",
                "file_path": "src/main.rs",
                "symbol_name": "main",
                "symbol_type": "function",
                "byte_range": [10, 50]
            }],
            "context": "fn main() { return 0; }\nfn helper() {}",
            "tokens_used": 12,
            "processing_time_ms": 1
        }"#);
    let s = render_tool_output("leindex.context", &payload, &args);
    assert!(s.contains("Symbol"), "missing Symbol field: {}", s);
    assert!(s.contains("main"), "missing symbol name: {}", s);
    assert!(s.contains("src/main.rs"), "missing file path: {}", s);
    assert!(s.contains("fn main()"), "missing expanded body: {}", s);
}

#[test]
fn test_render_symbol_lookup_uses_real_field_names() {
    // Regression: `lookup_single_symbol` returns `file` / `type` /
    // `byte_range` / `complexity` / `language` / `impact_radius`
    // / optional `source` — NOT the legacy `file_path` / `line` /
    // `symbol_type` / `signature` aliases. Verify every real
    // field is surfaced and the legacy aliases are not.
    let args = v(r#"{"symbol": "main", "include_source": true}"#);
    let payload = v(r#"{
            "symbol": "main",
            "type": "function",
            "file": "src/main.rs",
            "byte_range": [10, 60],
            "complexity": 3,
            "language": "rust",
            "callers": [{"name": "caller_a", "file": "src/lib.rs", "type": "function"}],
            "callees": [],
            "impact_radius": {"affected_symbols": 5, "affected_files": 2},
            "source": "fn main() { return 0; }"
        }"#);
    let s = render_tool_output("leindex.symbol-lookup", &payload, &args);
    assert!(s.contains("Symbol"));
    assert!(s.contains("main"));
    assert!(s.contains("File"), "missing File field: {}", s);
    assert!(s.contains("src/main.rs"), "missing real file: {}", s);
    assert!(s.contains("Type"), "missing Type field: {}", s);
    assert!(s.contains("function"), "missing real type: {}", s);
    assert!(s.contains("Language"), "missing Language field: {}", s);
    assert!(s.contains("rust"), "missing language: {}", s);
    assert!(s.contains("Range"), "missing Range field: {}", s);
    assert!(s.contains("bytes 10-60"), "missing byte range: {}", s);
    assert!(s.contains("Complexity"), "missing Complexity field: {}", s);
    assert!(s.contains("Impact"), "missing Impact field: {}", s);
    assert!(
        s.contains("5 symbols / 2 files"),
        "missing impact counts: {}",
        s
    );
    assert!(s.contains("caller_a"), "missing caller: {}", s);
    assert!(s.contains("Callers"));
    // Source preview (first non-empty line).
    assert!(s.contains("fn main()"), "missing source preview: {}", s);
    // Legacy aliases must NOT appear in the rendered output.
    assert!(
        !s.contains("file_path"),
        "renderer still emits file_path alias: {}",
        s
    );
    assert!(
        !s.contains("symbol_type"),
        "renderer still emits symbol_type alias: {}",
        s
    );
    assert!(
        !s.contains("Signature"),
        "renderer still emits Signature (legacy alias): {}",
        s
    );
}

#[test]
fn test_render_diagnostics_plain_output() {
    let payload = v(r#"{
                "project_path": "/repo",
                "indexed_files": 2,
                "system_health": {
                    "index_health": "healthy",
                    "pdg_loaded": true,
                    "pdg_nodes": 3,
                    "embedding_model": "model"
                },
                "issues": [{"severity": "warning", "message": "slow"}]
            }"#);
    // Updated alongside the boilerplate audit (brief §7 / SPEC universal
    // rules): `PDG loaded: true` is the always-true common case and carried
    // no information, so `render_diagnostics_health` no longer renders it.
    // The still-informative counters (pdg_nodes/edges) stay.
    assert_eq!(
        render_diagnostics(&payload, false),
        "── Diagnostics ──\n  Project: /repo\n  Indexed files: 2\n\n  System Health:\n    Index health: healthy\n    PDG nodes: 3\n    Embedding model: model\n\n  Issues:\n    warning slow\n"
    );
}

#[test]
fn test_render_diagnostics_embedding_measurement() {
    let mut payload = serde_json::json!({
        "embedding_preset": "embeddinggemma-2",
        "measured_embedding_dimension": null,
    });
    let output = render_diagnostics(&payload, false);
    assert!(output.contains("Embedding preset: embeddinggemma-2"));
    assert!(output.contains("Measured embedding dimension: unknown"));
    payload["measured_embedding_dimension"] = serde_json::json!(768);
    assert!(render_diagnostics(&payload, false).contains("Measured embedding dimension: 768"));
}

#[test]
fn test_render_project_map_community_groups() {
    let payload = v(r#"{
        "group_by": "community",
        "total_files_in_scope": 2,
        "communities": [{
            "community": 7,
            "label": "src::core",
            "file_count": 1,
            "files": [{"relative_path": "src/core.rs", "symbol_count": 3}]
        }],
        "ungrouped_files": [{"relative_path": "README.md", "symbol_count": 1}]
    }"#);
    let output = render_project_map(&payload, false);
    assert!(output.contains("Community groups (1)"), "output: {output}");
    assert!(output.contains("Community 7"), "output: {output}");
    assert!(output.contains("src::core"), "output: {output}");
    assert!(output.contains("src/core.rs"), "output: {output}");
    assert!(output.contains("Ungrouped (1 files)"), "output: {output}");
    assert!(output.contains("README.md"), "output: {output}");
}

#[test]
fn test_render_impact_plain_output() {
    let payload = v(r#"{
                "symbol": "alpha",
                "file": "src/lib.rs",
                "change_type": "modify",
                "risk_level": "high",
                "direct_callers": ["caller"],
                "transitive_affected_symbols": [{"name": "affected"}],
                "summary": "one caller",
                "transitive_affected_files": 2,
                "transitive_callers": 1,
                "community_breakdown": {
                    "same_community": 2,
                    "crossing": 3,
                    "boundaries": [{"from": 1, "to": 2, "symbols": 3}]
                }
            }"#);
    assert_eq!(
        render_impact(&payload, false),
        "── Impact Analysis ──\n  Symbol: alpha\n  File: src/lib.rs\n  Change type: modify\n  Risk: ● high\n\n  Direct callers (1):\n    ← caller\n\n  Transitive affected symbols (1):\n    → affected\n\n  Summary: one caller\n\n  Affected files: 2\n  Transitive callers: 1\n\n  Community boundaries:\n    Same community: 2\n    Crossing communities: 3\n    1 → 2: 3 symbols\n"
    );
}

#[test]
fn test_render_edit_metadata_plain_output() {
    // §3.4: the token leads the text surface. §3.6: the no-information
    // lines (`Risk level: low`, `Change count: N`, `Breaking: none`)
    // must NOT render even when the legacy fields are present.
    let preview = v(r#"{
                "preview_token": "tok123",
                "affected_symbols": ["alpha"],
                "affected_files": ["src/lib.rs"],
                "risk_level": "low",
                "change_count": 1,
                "breaking_changes": ["none"]
            }"#);
    let s = render_edit_preview(&preview, false);
    assert_eq!(
        s,
        "preview_token: tok123 — apply with preview_token + project_path\n  Affected symbols: alpha\n  Affected files: src/lib.rs\n"
    );
    assert!(
        !s.contains("Risk level"),
        "no-info risk line must be gone: {s}"
    );
    assert!(
        !s.contains("Change count"),
        "no-info count line must be gone: {s}"
    );
    assert!(
        !s.contains("Breaking"),
        "no-info breaking line must be gone: {s}"
    );

    // §3.6: a real finding renders with its reason.
    let risky = v(r#"{
                "affected_files": ["src/lib.rs"],
                "risk": {"level": "high", "reason": "src/lib.rs: high — pub signature changed, 14 callers"}
            }"#);
    let s = render_edit_preview(&risky, false);
    assert!(
        s.contains("risk: high — src/lib.rs: high — pub signature changed, 14 callers"),
        "real risk must render with reason: {s}"
    );

    let rename = v(r#"{
                "old_name": "alpha",
                "new_name": "beta",
                "files_affected": 2,
                "diffs_more": 1,
                "preview_only": true
            }"#);
    assert_eq!(
        render_rename_symbol(&rename, false),
        "  Rename: alpha → beta\n  Files affected: 2\n  Additional diffs: 1 more (not shown)\n  Preview only: changes not applied\n"
    );
}

#[test]
fn test_render_edit_preview_renders_requested_validation() {
    // §3.6/§6.x: when the handler includes a validation artifact, the
    // renderer surfaces it — a "valid" summary or the concrete failures.
    let valid = v(r#"{
            "preview_token": "tok123",
            "affected_files": ["src/lib.rs"],
            "validation": {
                "is_valid": true,
                "syntax_errors": [],
                "reference_issues": [],
                "semantic_drift": []
            }
        }"#);
    let s = render_edit_preview(&valid, false);
    assert!(
        s.contains("  Validation: valid"),
        "valid validation must render: {s}"
    );

    let invalid = v(r#"{
            "preview_token": "tok123",
            "affected_files": ["src/lib.rs"],
            "validation": {
                "is_valid": false,
                "syntax_errors": [{"line": 3, "column": 1, "message": "expected `;`"}],
                "reference_issues": [{"message": "undefined symbol `foo`"}],
                "semantic_drift": []
            }
        }"#);
    let s = render_edit_preview(&invalid, false);
    assert!(
        s.contains("Validation: syntax: expected `;`"),
        "syntax failure must render: {s}"
    );
    assert!(
        s.contains("Validation: reference: undefined symbol `foo`"),
        "reference failure must render: {s}"
    );
}

#[test]
fn test_render_file_summary_plain_output() {
    let payload = v(r#"{
                "file_path": "src/lib.rs",
                "language": "rust",
                "line_count": 10,
                "symbol_count": 2,
                "module_role": "library",
                "symbols": [
                    {"name": "alpha", "type": "function"},
                    {"name": "Beta", "type": "struct"}
                ]
            }"#);

    let output = render_tool_output_plain("leindex_file_summary", &payload, &v("{}"));

    assert_eq!(
        output,
        "── File Summary ──\n  File: src/lib.rs\n  Language: rust\n  Lines: 10\n  Symbols: 2\n  Role: library\n\n  Symbols:\n    • alpha\n    • Beta\n"
    );
}

#[test]
fn test_render_write_shows_confirmation_not_diff() {
    // Regression: `WriteHandler` returns
    // `{success, file_path, language, symbols}` and must NOT be
    // routed through `render_diff_value` (which expects
    // `diff` / `diffs` / `diff_text` and returns empty for the
    // write payload).
    let args = v(r#"{"file_path": "src/lib.rs", "content": "// hello"}"#);
    let payload = v(r#"{
            "success": true,
            "file_path": "src/lib.rs",
            "language": "rust",
            "symbols": [
                {"name": "alpha", "type": "fn() -> ()", "range": [0, 9]},
                {"name": "beta",  "type": "fn() -> ()", "range": [10, 19]}
            ]
        }"#);
    let s = render_tool_output("leindex.write", &payload, &args);
    assert!(s.contains("Wrote"), "missing confirmation header: {}", s);
    assert!(s.contains("src/lib.rs"), "missing file path: {}", s);
    assert!(s.contains("Language"), "missing language field: {}", s);
    assert!(s.contains("rust"), "missing language value: {}", s);
    assert!(s.contains("alpha"), "missing symbol name: {}", s);
    assert!(s.contains("beta"), "missing symbol name: {}", s);
    // Diff-style gutters (line numbers) must NOT appear.
    assert!(!s.contains("│"), "write must not render diff gutter: {}", s);
}

#[test]
fn test_render_edit_apply_shows_confirmation_not_diff() {
    // Regression: `EditApplyHandler` returns
    // `{success, changes_applied, file_path, edit_region,
    // affected_symbols, affected_files, breaking_changes}` and
    // must NOT be routed through `render_diff_value` (which
    // expects `diff` / `diffs` / `diff_text` and returns empty
    // for the apply payload).
    let args = v(r#"{"file_path": "src/lib.rs"}"#);
    let payload = v(r#"{
            "success": true,
            "changes_applied": 2,
            "file_path": "src/lib.rs",
            "edit_region": "1: // hello\n2: fn alpha() {}",
            "affected_symbols": ["alpha", "beta"],
            "affected_files": ["src/lib.rs"],
            "breaking_changes": []
        }"#);
    let s = render_tool_output("leindex.edit-apply", &payload, &args);
    assert!(s.contains("Applied"), "missing applied header: {}", s);
    assert!(s.contains("src/lib.rs"), "missing file path: {}", s);
    assert!(
        s.contains("Affected symbols"),
        "missing affected symbols: {}",
        s
    );
    assert!(
        s.contains("Affected files"),
        "missing affected files: {}",
        s
    );
    // The surrounding region must be shown.
    assert!(s.contains("// hello"), "missing surrounding region: {}", s);
    // Diff-style gutters must NOT appear.
    assert!(
        !s.contains("│"),
        "edit-apply must not render diff gutter: {}",
        s
    );
}

#[test]
fn test_render_edit_apply_noop_shows_message() {
    // No-op path: changes_applied == 0, message describes why.
    let args = v(r#"{"file_path": "src/lib.rs"}"#);
    let payload = v(r#"{
            "success": true,
            "changes_applied": 0,
            "message": "No changes to apply (content identical)"
        }"#);
    let s = render_tool_output("leindex.edit-apply", &payload, &args);
    assert!(s.contains("No-op"), "missing no-op header: {}", s);
    assert!(
        s.contains("content identical"),
        "missing no-op message: {}",
        s
    );
}

#[test]
fn test_render_edit_apply_renders_object_edit_region() {
    // Regression: `trim_edit` preserves `edit_region` as an
    // object (e.g. `{"start": 10, "end": 25}`) for apply-
    // shaped payloads. The CLI renderer used to look only for
    // the string form, which would silently drop the region
    // context. Now it renders the object form as
    // `Surrounding region: bytes 10..25` so the LLM-visible
    // payload is never truncated by a shape mismatch.
    let args = v(r#"{"file_path": "src/lib.rs"}"#);
    let payload = v(r#"{
            "success": true,
            "changes_applied": 3,
            "file_path": "src/lib.rs",
            "edit_region": {"start": 10, "end": 25},
            "message": "Applied 3 changes"
        }"#);
    let s = render_tool_output("leindex.edit-apply", &payload, &args);
    assert!(
        s.contains("Surrounding region"),
        "missing surrounding region label: {}",
        s
    );
    assert!(
        s.contains("bytes 10..25"),
        "missing structured edit_region range: {}",
        s
    );
}

#[test]
fn test_render_edit_apply_string_region_no_duplicate_text() {
    // Regression: when `edit_region` is a string (the
    // multi-line surrounding excerpt form), the renderer
    // must NOT print the raw multi-line text on the
    // `Surrounding region:` header line — that would
    // duplicate the per-line colorized expansion emitted
    // below the header. The header is a marker; the lines
    // themselves go on the indented block.
    let args = v(r#"{"file_path": "src/lib.rs"}"#);
    let payload = v(r#"{
            "success": true,
            "changes_applied": 1,
            "file_path": "src/lib.rs",
            "edit_region": "1: // hello\n2: fn alpha() {}\n3: fn beta() {}\n",
            "message": "Applied 1 change"
        }"#);
    let s = render_tool_output("leindex.edit-apply", &payload, &args);
    let stripped = strip_ansi(&s);
    // The string body must appear in the per-line
    // expansion (the `      // hello` indented line), so
    // the comment marker IS in the output.
    assert!(
        stripped.contains("// hello"),
        "per-line expansion missing: {}",
        stripped
    );
    assert!(stripped.contains("fn alpha() {}"));
    assert!(stripped.contains("fn beta() {}"));
    // The header line itself must be a single marker
    // line — NOT the raw multi-line text concatenated.
    // We assert that the `Surrounding region:` line, when
    // stripped, does not also include the function
    // bodies (which would be the duplication symptom).
    let header_line = stripped
        .lines()
        .find(|l| l.contains("Surrounding region"))
        .unwrap_or("");
    assert!(
        !header_line.contains("fn alpha()"),
        "string edit_region body leaked into header line: {:?}",
        header_line
    );
    assert!(
        !header_line.contains("fn beta()"),
        "string edit_region body leaked into header line: {:?}",
        header_line
    );
}

#[test]
fn test_render_edit_apply_renders_partial_object_edit_region() {
    // When the trimmer preserves a half-shape object (only
    // `start`, or only `end`, or neither), the renderer must
    // still surface what is present rather than dropping the
    // region entirely.
    let args = v(r#"{"file_path": "src/lib.rs"}"#);
    let payload = v(r#"{
            "success": true,
            "changes_applied": 1,
            "file_path": "src/lib.rs",
            "edit_region": {"start": 7},
            "message": "Applied 1 change"
        }"#);
    let s = render_tool_output("leindex.edit-apply", &payload, &args);
    assert!(
        s.contains("bytes 7.."),
        "missing open-ended start range: {}",
        s
    );
}

#[test]
fn test_render_context_does_not_mislabel_byte_offset_as_line() {
    // Regression: `results[0].byte_range[0]` is a byte offset,
    // not a line number. The CLI must NOT show the byte offset
    // in the `Line` field or as the gutter base. The byte
    // range is still surfaced as a `Range: bytes X-Y` hint.
    let args = v(r#"{"node_id": "main"}"#);
    let payload = v(r#"{
            "query": "Context for main",
            "results": [{
                "rank": 1,
                "node_id": "src/main.rs:main",
                "file_path": "src/main.rs",
                "symbol_name": "main",
                "symbol_type": "function",
                "byte_range": [15342, 15400]
            }],
            "context": "fn main() {\n    return 0;\n}"
        }"#);
    let s = render_tool_output("leindex.context", &payload, &args);
    // The byte offset (15342) must NOT appear as a line value.
    assert!(
        !s.contains("Line: 15342"),
        "renderer mislabelled byte offset as line number: {}",
        s
    );
    // The byte range is still surfaced as a Range hint.
    assert!(s.contains("Range"), "missing range hint: {}", s);
    assert!(s.contains("bytes 15342-15400"), "missing byte range: {}", s);
    // The snippet gutter must start at 1 (relative to the
    // snippet), not at the byte offset. The gutter value
    // (right-padded to 4 chars) is followed by an ANSI reset
    // and the `│` separator; the gutter text itself sits
    // between the leading "  " (two-space indent) and the `│`
    // separator, so we strip ANSI escapes and look for the
    // gutter lines.
    let stripped = strip_ansi(&s);
    // The first gutter line should be "   1│", not "15342│".
    let first_gutter = stripped.lines().find(|l| l.contains('│')).unwrap_or("");
    assert!(
        first_gutter.contains("   1│"),
        "first gutter line must start at 1, got {:?}",
        first_gutter
    );
    // No gutter line should start with "15342" (the byte
    // offset) — every gutter should be a small relative line
    // number, since the snippet has at most a handful of
    // lines.
    for l in stripped.lines() {
        if l.contains('│') {
            assert!(
                !l.contains("15342│"),
                "gutter line must not use byte offset: {:?}",
                l
            );
        }
    }
}

#[test]
fn test_render_context_uses_legacy_line_field() {
    // Regression: legacy flat-shape payloads carry a real
    // `line` field; the renderer must use that and the gutter
    // must start at that line.
    let args = v(r#"{"node_id": "main"}"#);
    let payload = v(r#"{
            "symbol": "main",
            "file_path": "src/main.rs",
            "symbol_type": "function",
            "line": 42,
            "content": "fn main() { return 0; }"
        }"#);
    let s = render_tool_output("leindex.context", &payload, &args);
    let stripped = strip_ansi(&s);
    assert!(
        stripped.contains("Line: 42"),
        "missing line field: {}",
        stripped
    );
    // The gutter must start at 42 (right-padded to width 4).
    let first_gutter = stripped.lines().find(|l| l.contains('│')).unwrap_or("");
    assert!(
        first_gutter.contains("  42│"),
        "gutter must start at 42, got {:?}",
        first_gutter
    );
}

#[test]
fn test_render_flat_files_drops_unused_label_string() {
    // Regression: `cx_label.1` ("low"/"med"/"high") was
    // computed but never used. Confirm the colour-coded
    // integer is still rendered and no `low`/`med`/`high`
    // text leaks into the output.
    let files = v(r#"[
            {"path": "src/main.rs", "symbol_count": 3, "total_complexity": 5, "incoming_dependencies": 0, "outgoing_dependencies": 0},
            {"path": "src/lib.rs",  "symbol_count": 12, "total_complexity": 25, "incoming_dependencies": 1, "outgoing_dependencies": 0}
        ]"#);
    let s = render_flat_files(files.as_array().unwrap(), false);
    assert!(s.contains("src/main.rs"));
    assert!(s.contains("src/lib.rs"));
    assert!(s.contains("cx:5"), "missing complexity value: {}", s);
    assert!(s.contains("cx:25"), "missing complexity value: {}", s);
    // The unused label strings must NOT appear in the output.
    assert!(!s.contains("low"), "unused label leaked: {}", s);
    assert!(!s.contains("med"), "unused label leaked: {}", s);
    assert!(!s.contains("high"), "unused label leaked: {}", s);
}

/// Regression for P2 #3342365976: `lookup_symbols_batch` returns
/// a wrapper {batch:true, count, results:[ ... ]}. The previous
/// renderer emitted the header plus a Count field but no per-entry
/// output, because `symbol` / `file` / `type` were at the entry
/// level, not the top level. The fix branches on `batch:true` and
/// recurses into each result.
#[test]
fn test_render_symbol_lookup_batch_renders_each_entry() {
    let args = v(r#"{"symbols": ["main", "lib_init"]}"#);
    let payload = v(r#"{
            "batch": true,
            "count": 2,
            "results": [
                {
                    "symbol": "main",
                    "type": "function",
                    "file": "src/main.rs",
                    "byte_range": [10, 60],
                    "complexity": 3,
                    "language": "rust",
                    "callers": [],
                    "callees": [],
                    "impact_radius": {"affected_symbols": 5, "affected_files": 2}
                },
                {
                    "symbol": "lib_init",
                    "type": "function",
                    "file": "src/lib.rs",
                    "byte_range": [100, 200],
                    "complexity": 7,
                    "language": "rust",
                    "callers": [],
                    "callees": [],
                    "impact_radius": {"affected_symbols": 0, "affected_files": 0}
                }
            ]
        }"#);
    let s = render_tool_output("leindex.symbol-lookup", &payload, &args);
    // Batch header and count.
    assert!(
        s.contains("Symbol Lookup (batch)"),
        "missing batch header: {}",
        s
    );
    assert!(s.contains("Count"), "missing Count field: {}", s);
    // Each entry must appear with its own Symbol / File / Type.
    assert!(s.contains("main"), "missing first entry symbol: {}", s);
    assert!(s.contains("lib_init"), "missing second entry symbol: {}", s);
    assert!(s.contains("src/main.rs"), "missing first entry file: {}", s);
    assert!(s.contains("src/lib.rs"), "missing second entry file: {}", s);
    // The byte range from each entry must be present.
    assert!(
        s.contains("bytes 10-60"),
        "missing first entry range: {}",
        s
    );
    assert!(
        s.contains("bytes 100-200"),
        "missing second entry range: {}",
        s
    );
}

/// Empty batch returns the wrapper with a "(no results)" marker
/// rather than emitting only a header + Count line.
#[test]
fn test_render_symbol_lookup_batch_empty() {
    let args = v(r#"{"symbols": []}"#);
    let payload = v(r#"{"batch": true, "count": 0, "results": []}"#);
    let s = render_tool_output("leindex.symbol-lookup", &payload, &args);
    assert!(
        s.contains("Symbol Lookup (batch)"),
        "missing batch header: {}",
        s
    );
    assert!(s.contains("(no results)"), "missing empty marker: {}", s);
}

#[test]
fn test_render_search_surfaces_system_one_footer() {
    // The gate attaches `_system_one` to the JSON payload; the L1 text
    // surface must show it, or the model never learns its call was
    // healed/filtered (the annotation would be JSON-only at L2).
    let args = v(r#"{"query": "foo", "top_k": 500}"#);
    let payload = v(r#"{
        "count": 2,
        "results": [
            {"file_path": "/p.rs", "symbol_name": "f", "score": 0.5},
            {"file_path": "/q.rs", "symbol_name": "g", "score": 0.4}
        ],
        "_system_one": {
            "healed": [{"param": "top_k", "from": 500, "to": 100, "by": "code"}],
            "filtered": {"count": 2, "reasons": ["irrelevant", "irrelevant"]}
        }
    }"#);
    let s = render_tool_output("leindex.search", &payload, &args);
    assert!(
        s.contains("System-One: top_k 500 → 100 (code); filtered 2 results"),
        "gate footer missing: {}",
        s
    );
    // Zero tokens when the gate did nothing.
    let clean_payload = v(r#"{
        "count": 1,
        "results": [{"file_path": "/p.rs", "symbol_name": "f", "score": 0.5}]
    }"#);
    let s2 = render_tool_output("leindex.search", &clean_payload, &args);
    assert!(!s2.contains("System-One:"), "footer leaked: {}", s2);
}

/// Brief §3.3 regression: a FRESH index must cost zero footer bytes. The old
/// renderer emitted `\nFreshness: status=fresh, generation=N\n` on every
/// response — per-call boilerplate the caller never asked for; the structured
/// `_meta.freshness` badge already carries the same facts for machine readers.
#[test]
fn test_fresh_payload_renders_zero_footer_bytes() {
    let args = v(r#"{"query": "foo"}"#);
    let payload = v(r#"{
        "count": 1,
        "results": [{"file_path": "/p.rs", "symbol_name": "f", "score": 0.5}],
        "_meta": {"freshness": {"generation": 695, "status": "fresh"}}
    }"#);
    let s = render_tool_output("leindex.search", &payload, &args);
    assert!(!s.contains("[index:"), "fresh must render no footer: {s}");
    assert!(
        !s.contains("Freshness:"),
        "the old Freshness line must stay gone: {s}"
    );
    assert!(
        !s.contains("Advisory:"),
        "fresh must never carry an advisory: {s}"
    );
}

/// Brief §3.2 regression: a genuinely stale payload renders exactly ONE
/// compact header-style line (plus the advisory when present), and the line
/// never recommends `force_reindex` — the incremental `leindex_manage
/// action=index` advisory text is the documented refresh path.
#[test]
fn test_stale_payload_renders_one_line_without_force() {
    let args = v(r#"{"query": "foo"}"#);
    let payload = v(r#"{
        "count": 1,
        "results": [{"file_path": "/p.rs", "symbol_name": "f", "score": 0.5}],
        "_meta": {"freshness": {
            "generation": 695,
            "status": "stale",
            "changed_unindexed_count": 3
        }}
    }"#);
    let s = render_tool_output("leindex.search", &payload, &args);
    assert!(
        s.contains("\n[index: stale gen=695 changed=3]\n"),
        "stale must render the one compact line: {s}"
    );
    assert_eq!(
        s.matches("[index:").count(),
        1,
        "exactly one footer line, not a block: {s}"
    );
    assert!(
        !s.contains("Freshness:"),
        "the old Freshness line must stay gone: {s}"
    );
    // No advisory in the payload -> no advisory line, and no stale advisory
    // text anywhere.
    assert!(!s.contains("Advisory:"), "no advisory, no line: {s}");
    assert!(
        !s.contains("force"),
        "the text surface must never say force: {s}"
    );
    assert!(
        !s.contains(crate::cli::mcp::helpers::STALE_ADVISORY),
        "a payload without an advisory must not grow one: {s}"
    );
}

/// N-11: the `status_note` clarifier lives on the structured badge only; the
/// fresh status means the renderer emits no footer at all, so the note can
/// never reach the text surface as per-call boilerplate.
#[test]
fn test_n11_status_note_never_reaches_the_text_surface() {
    let args = v(r#"{"query": "foo"}"#);
    let payload = v(r#"{
        "count": 1,
        "results": [{"file_path": "/p.rs", "symbol_name": "f", "score": 0.5}],
        "_meta": {"freshness": {
            "generation": 2,
            "status": "fresh",
            "changed_unindexed_count": 1,
            "status_note": "fresh = the last index run completed; 1 file(s) changed in the worktree since then"
        }}
    }"#);
    let s = render_tool_output("leindex.search", &payload, &args);
    assert!(
        !s.contains("status_note"),
        "the N-11 note must stay in _meta: {s}"
    );
    assert!(
        !s.contains("changed in the worktree"),
        "no per-call clarifier prose: {s}"
    );
    assert!(!s.contains("[index:"), "fresh: no footer at all: {s}");
}

/// §6.6 overlay: compact `file:line severity code message-first-line` lines
/// for the diagnostics attached to a read.
#[test]
fn test_render_read_file_renders_attached_diagnostics_compact() {
    let data = v(r#"{
        "file_path": "/p/src/lib.rs",
        "start_line": 1,
        "end_line": 5,
        "language": "rust",
        "content": "1 fn a() {}\n2 fn b() {}\n",
        "diagnostics": [
            {"file": "/p/src/lib.rs", "line": 2, "severity": "error", "code": "E0308", "message": "mismatched types\nhelp: a hint"},
            {"file": "/p/src/lib.rs", "line": 4, "severity": "warning", "code": null, "message": "unused variable"}
        ]
    }"#);
    let s = render_tool_output("leindex.read_file", &data, &serde_json::json!({}));
    assert!(
        s.contains("/p/src/lib.rs:2 error E0308 mismatched types"),
        "{s}"
    );
    assert!(s.contains("/p/src/lib.rs:4 warning unused variable"), "{s}");
    assert!(
        !s.contains("help: a hint"),
        "only the first message line may render: {s}"
    );
}

/// The overlay must cost zero bytes when a read has no diagnostics.
#[test]
fn test_render_read_file_emits_nothing_without_diagnostics() {
    let data = v(r#"{
        "file_path": "/p/src/lib.rs",
        "start_line": 1,
        "end_line": 5,
        "content": "1 fn a() {}\n"
    }"#);
    let s = render_tool_output("leindex.read_file", &data, &serde_json::json!({}));
    assert!(!s.contains("Diagnostics"), "{s}");
}

/// A paged project map must show its continuation on the default (text)
/// tier too: the payload carries `next`/`next_offset`, and a client that
/// renders text could otherwise never resume past the first page.
#[test]
fn test_render_project_map_shows_the_continuation_token() {
    let data = v(r#"{
        "project_root": "/p",
        "scope": "/p",
        "total_files_in_scope": 12,
        "offset": 0,
        "count": 2,
        "has_more": true,
        "next_offset": 2,
        "next": "tok-123",
        "files": [{"relative_path": "a.rs", "symbol_count": 1}]
    }"#);
    let s = render_tool_output("leindex.project_map", &data, &Value::Null);
    assert!(s.contains("… more files: offset=2 next=tok-123"), "{s}");

    // No continuation line when the page is complete.
    let complete = v(r#"{
        "project_root": "/p",
        "scope": "/p",
        "total_files_in_scope": 1,
        "offset": 0,
        "count": 1,
        "has_more": false,
        "files": [{"relative_path": "a.rs", "symbol_count": 1}]
    }"#);
    let s = render_tool_output("leindex.project_map", &complete, &Value::Null);
    assert!(!s.contains("more files"), "{s}");
}

/// §4.3/§3.6: requested post-apply validation echoes (`validate:"syntax"` / `validate:"check"`)
/// ride on every changed-file response. The applied-lines echo must not hide them: a validated
/// edit that failed its check must render its failure, not look identical to a clean one
/// (Codex round 1, id 4653371664).
#[test]
fn test_render_edit_apply_renders_requested_validation_echoes() {
    let data = v(r#"{
        "success": true,
        "changes_applied": 1,
        "applied_lines": ["Applied: src/a.rs:L1-5 (+4/-0) in fn a"],
        "syntax": [
            {"path": "src/a.rs", "summary": "1 error(s): 3:1 ERROR", "errors": ["3:1 ERROR"]}
        ],
        "check": {
            "files": [
                {"file": "src/a.rs", "exit_code": 1, "headline": "error[E0308]: mismatched types", "error_count": 2, "failures": [], "warning_counts": {}}
            ]
        }
    }"#);
    let s = render_edit_apply(&data, false);
    assert!(s.contains("Applied: src/a.rs:L1-5 (+4/-0) in fn a"), "{s}");
    assert!(
        s.contains("Syntax src/a.rs: 1 error(s): 3:1 ERROR"),
        "syntax outcome must render: {s}"
    );
    assert!(
        s.contains("Check src/a.rs: error[E0308]: mismatched types (2 errors)"),
        "check outcome must render: {s}"
    );
    assert!(s.contains("error[E0308]"), "{s}");
}

/// Without the validation keys the apply echo gains no extra lines.
#[test]
fn test_render_edit_apply_validation_echoes_are_absent_without_request() {
    let data = v(r#"{
        "success": true,
        "changes_applied": 1,
        "applied_lines": ["Applied: src/a.rs:L1-5 (+4/-0) in fn a"]
    }"#);
    let s = render_edit_apply(&data, false);
    assert!(s.contains("Applied: src/a.rs:L1-5 (+4/-0) in fn a"), "{s}");
    assert!(!s.contains("Syntax "), "{s}");
    assert!(!s.contains("Check "), "{s}");
}

/// The syntax-validation echo must survive the L1 transport chain with the
/// handler's REAL field name. `attach_syntax_validation` emits `{ path,
/// summary, errors }`; an earlier renderer required `display_path`, so even a
/// failing validated edit rendered only its success echo on the default MCP
/// path. This test feeds a handler-shaped payload through trim → render, the
/// exact route the LLM sees (Codex round 9).
#[test]
fn test_render_edit_apply_validation_echoes_survive_the_l1_transport_chain() {
    use crate::cli::mcp::output::trim::trim_llm_payload;
    let raw = v(r#"{
        "success": true,
        "changes_applied": 1,
        "applied_lines": ["Applied: src/a.rs:L1-5 (+4/-0) in fn a"],
        "syntax": [
            {"path": "src/a.rs", "summary": "1 error(s): 3:1 ERROR", "errors": ["3:1 ERROR"]}
        ]
    }"#);
    let trimmed = trim_llm_payload("leindex_edit_apply", &raw);
    let s = render_tool_output_plain("leindex_edit_apply", &trimmed, &Value::Null);
    assert!(
        s.contains("Syntax src/a.rs: 1 error(s): 3:1 ERROR"),
        "the syntax failure must reach the rendered payload: {s}"
    );
    assert!(s.contains("Applied: src/a.rs:L1-5 (+4/-0) in fn a"), "{s}");
}

#[test]
fn test_typed_cli_search_matches_previous_json_projection() {
    use crate::search::{ranking::Score, search::SearchResult};

    let hit = SearchResult {
        rank: 1,
        node_id: "s1".into(),
        file_path: "src/entrée.rs".into(),
        symbol_name: "recherche".into(),
        symbol_type: Some("function".into()),
        signature: Some("unused by the standalone summary".into()),
        complexity: 4,
        caller_count: None,
        dependency_count: None,
        language: "rust".into(),
        score: Score {
            overall: 0.875,
            ..Score::default()
        },
        context: Some(format!("  {}  \nignored second line", "é".repeat(200))),
        byte_range: (0, 22),
        fragment_byte_range: None,
        line_number: Some(9),
    };
    let mut blank = hit.clone();
    blank.symbol_name.clear();
    blank.score.overall = f32::NAN;
    blank.context = Some("\nnot a first line".to_string());
    let results = [hit, blank];

    // This is the exact visible subset of the old standalone JSON projection.
    let previous = Value::Array(
        results
            .iter()
            .map(|row| {
                serde_json::json!({
                    "file_path": row.file_path,
                    "symbol": row.symbol_name,
                    "score": row.score.overall,
                    "context": row.context,
                })
            })
            .collect(),
    );
    assert_eq!(
        render_cli_search(&results, "unicode"),
        render_tool_output(
            "leindex.search",
            &previous,
            &serde_json::json!({ "query": "unicode" })
        )
    );
}

#![cfg(feature = "cli")]

use std::path::Path;
use std::process::Command;

fn leindex(project: &Path, home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_leindex"));
    command
        .current_dir(project)
        .env("LEINDEX_HOME", home)
        .env_remove("LEINDEX_LEGACY")
        .env_remove("LEINDEX_MEMORY_REPORT")
        .env("LEINDEX_FEATURE_GENERATION_READERS", "1")
        .env("LEINDEX_FEATURE_GENERATION_MIGRATION", "0")
        .env("LEINDEX_FEATURE_NEURAL_SEARCH", "0")
        .env("LEINDEX_FEATURE_REMOTE_EMBEDDINGS", "0")
        .env("LEINDEX_SKIP_POST_INSTALL_HOOK", "1");
    command
}

#[test]
fn test_search_process_preserves_flags_alias_and_shutdown_report() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let home = temp.path().join("home");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        project.join("lib.rs"),
        "pub fn target_marker() -> usize { 123 }\n",
    )
    .unwrap();
    let indexed = leindex(&project, &home)
        .arg("index")
        .arg(&project)
        .output()
        .unwrap();
    assert!(indexed.status.success(), "{indexed:?}");

    let direct = leindex(&project, &home)
        .args(["search", "target_marker", "--top-k", "1", "--rerank", "off"])
        .arg("--project")
        .arg(&project)
        .output()
        .unwrap();
    assert!(direct.status.success(), "{direct:?}");
    let text = String::from_utf8_lossy(&direct.stdout);
    assert!(
        text.contains("target_marker") && !text.contains("No results found"),
        "{text}"
    );

    let report_path = temp.path().join("search.json");
    let alias = leindex(&project, &home)
        .arg("-p")
        .arg(&project)
        .args([
            "leindex_search",
            "target_marker",
            "--top-k",
            "1",
            "--rerank",
            "off",
        ])
        .arg("--memory-report")
        .arg(&report_path)
        .output()
        .unwrap();
    assert!(alias.status.success(), "{alias:?}");
    assert_eq!(alias.stdout, direct.stdout);
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(report_path).unwrap()).unwrap();
    assert_eq!(report["version"], 1);
    assert!(report["peak_rss_bytes"].as_u64().is_some());
}

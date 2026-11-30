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

#[test]
fn test_leased_search_preserves_metadata_and_matches_registration_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let home = temp.path().join("home");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        project.join("lib.rs"),
        "pub fn stable_marker() -> usize { 42 }\n",
    )
    .unwrap();
    let indexed = leindex(&project, &home)
        .arg("index")
        .arg(&project)
        .output()
        .unwrap();
    assert!(indexed.status.success(), "{indexed:?}");

    let db = rusqlite::Connection::open(project.join(".leindex/leindex.db")).unwrap();
    assert_eq!(
        db.execute("UPDATE project_metadata SET display_name = 'keep me'", [])
            .unwrap(),
        1
    );
    let project_row = || {
        db.query_row(
            "SELECT id, unique_project_id, display_name FROM project_metadata",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .unwrap()
    };
    let before = project_row();

    let run_search = || {
        leindex(&project, &home)
            .args(["search", "stable_marker"])
            .output()
            .unwrap()
    };
    let leased = run_search();
    assert!(leased.status.success(), "{leased:?}");
    assert_eq!(project_row(), before);
    let output = String::from_utf8_lossy(&leased.stdout);
    assert!(output.contains("stable_marker") && !output.contains("No results found"));

    // Force the pre-existing writer initialization for an unregistered path,
    // without disabling generation readers or changing indexed inputs.
    assert_eq!(db.execute("DELETE FROM project_metadata", []).unwrap(), 1);
    let fallback = run_search();
    assert!(fallback.status.success(), "{fallback:?}");
    assert_eq!(fallback.stdout, leased.stdout);
    assert!(project_row().2.is_none());
}

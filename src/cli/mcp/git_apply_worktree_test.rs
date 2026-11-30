use crate::cli::mcp::git_apply::{handle, token_now};
use crate::cli::mcp::git_apply_test_support::{git, scratch};
use crate::cli::mcp::git_handler::plan_argv_for;
use serde_json::{Value, json};
use std::path::Path;

fn plan(root: &Path, args: &Value) -> String {
    let argv = plan_argv_for("reset", root, args).unwrap();
    token_now(root, "reset", &argv).unwrap()
}

#[tokio::test]
async fn clean_rejects_new_content_without_deleting_it() {
    let repo = scratch();
    let root = repo.path();
    let scratch_dir = root.join("scratch");
    std::fs::create_dir(&scratch_dir).unwrap();
    let entry = scratch_dir.join("notes.txt");
    std::fs::write(&entry, "old").unwrap();
    let args = json!({"clean": true, "target": "-fd"});
    let reviewed = plan(root, &args);
    assert_eq!(plan(root, &args), reviewed);

    // Git's dry-run still names the same containing directory, and even the
    // leaf filename and length match. Only the exact bytes changed.
    std::fs::write(&entry, "new").unwrap();
    assert_ne!(plan(root, &args), reviewed);
    let error = handle(
        "reset",
        root,
        &json!({"clean": true, "target": "-fd", "preview_token": reviewed}),
    )
    .await
    .expect_err("different content must require a fresh review");
    assert!(error.message_with_hint().contains("preview_token"));
    assert_eq!(std::fs::read_to_string(&entry).unwrap(), "new");
}

#[test]
fn clean_binds_new_empty_directories_below_a_reviewed_directory() {
    let repo = scratch();
    let root = repo.path();
    let dir = root.join("temporary");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("notes"), "keep the fixture stable").unwrap();
    let args = json!({"clean": true, "target": "-d"});
    let reviewed = plan(root, &args);
    std::fs::create_dir(dir.join("new-empty-directory")).unwrap();
    assert_ne!(plan(root, &args), reviewed);
}

#[tokio::test]
async fn clean_preserves_nested_repositories_even_for_compact_alias() {
    let repo = scratch();
    let root = repo.path();
    let nested = root.join("nested");
    std::fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q", "-b", "master"]);
    let garbage = root.join("garbage.txt");
    std::fs::write(&garbage, "ordinary temporary file").unwrap();
    let reviewed = plan(root, &json!({"clean": true, "target": "-fd"}));
    let applied = handle(
        "reset",
        root,
        &json!({"clean": true, "target": "-fd", "preview_token": reviewed}),
    )
    .await
    .expect("ordinary cleanup should succeed");
    assert_eq!(applied["applied"], true);
    assert!(nested.join(".git").is_dir());
    assert!(!garbage.exists());
}

#[tokio::test]
async fn hard_reset_rejects_unsaved_worktree_content_from_subdirectory() {
    let repo = scratch();
    let root = repo.path();
    let subdirectory = root.join("nested");
    std::fs::create_dir(&subdirectory).unwrap();
    let tracked = root.join("f.txt");
    std::fs::write(&tracked, "old\n").unwrap();
    let args = json!({"hard": true, "target": "HEAD"});
    let reviewed = plan(&subdirectory, &args);
    assert_eq!(plan(&subdirectory, &args), reviewed);

    // HEAD, index, changed path and byte count stay the same.
    std::fs::write(&tracked, "new\n").unwrap();
    assert_ne!(plan(&subdirectory, &args), reviewed);
    let error = handle(
        "reset",
        &subdirectory,
        &json!({"hard": true, "target": "HEAD", "preview_token": reviewed}),
    )
    .await
    .expect_err("the full worktree must be re-reviewed");
    assert!(error.message_with_hint().contains("preview_token"));
    assert_eq!(std::fs::read_to_string(&tracked).unwrap(), "new\n");
}

#[test]
fn hard_reset_binds_ignored_obstructions_to_the_reviewed_target() {
    let repo = scratch();
    let root = repo.path();
    std::fs::write(root.join(".gitignore"), "future\n").unwrap();
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-qm", "ignore the fixture path"]);
    git(root, &["checkout", "-qb", "future-target"]);
    std::fs::write(root.join("future"), "future tracked file").unwrap();
    git(root, &["add", "-f", "future"]);
    git(root, &["commit", "-qm", "add target file"]);
    git(root, &["checkout", "-q", "master"]);
    std::fs::create_dir(root.join("future")).unwrap();
    let obstruction = root.join("future/private-notes");
    std::fs::write(&obstruction, "old").unwrap();

    let args = json!({"hard": true, "target": "future-target"});
    let reviewed = plan(root, &args);
    std::fs::write(&obstruction, "new").unwrap();
    assert_ne!(plan(root, &args), reviewed);
}

#[cfg(unix)]
#[test]
fn clean_binds_quoted_names_and_symlinks_without_reading_the_target() {
    use std::os::unix::fs::symlink;

    let repo = scratch();
    let root = repo.path();
    let link = root.join("link\twith a newline\n");
    let external = tempfile::tempdir().unwrap();
    let target = external.path().join("ordinary-file");
    std::fs::write(&target, "original").unwrap();
    symlink(&target, &link).unwrap();

    let args = json!({"clean": true, "target": "-d"});
    let reviewed = plan(root, &args);
    std::fs::write(&target, "changed").unwrap();
    assert_eq!(plan(root, &args), reviewed);
    std::fs::remove_file(&link).unwrap();
    std::fs::write(&link, "now a regular file").unwrap();
    assert_ne!(plan(root, &args), reviewed);
}

//! Preview-token BINDING tests: object-id acceptance and target tracking.
//!
use super::super::git_apply_test_support::git;
use super::*;

/// A SHA-256 repository must resolve its target, and the binding must track it.
/// `resolve_oid` tested `oid.len() == 40` by hand, so every SHA-256 commit id
/// was rejected and the target bound as `unresolved:<name>` — hashed into the
/// preview token, so a moved branch could no longer invalidate it.
#[test]
fn test_accepted_oid_and_binding_work_on_a_sha256_repository() {
    // The predicate accepts both hash lengths and still rejects non-oids.
    let sha1 = "a".repeat(40);
    let sha256 = "0123456789abcdef".repeat(4);
    assert_eq!(accepted_oid(&sha1), Some(sha1));
    assert_eq!(accepted_oid(&format!(" {sha256}\n")), Some(sha256));
    for junk in ["", "HEAD", "unresolved:x", &"a".repeat(39), &"g".repeat(64)] {
        assert_eq!(accepted_oid(junk), None, "must reject {junk:?}");
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(
        root,
        &["init", "-q", "--object-format=sha256", "-b", "master"],
    );
    git(root, &["config", "user.name", "t"]);
    git(root, &["config", "user.email", "t@t"]);
    git(root, &["config", "commit.gpgSign", "false"]);
    std::fs::write(root.join("f.txt"), "a\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "one"]);
    git(root, &["branch", "moved"]);

    let argv = plan_argv_for("checkout", root, &json!({ "target": "moved" })).unwrap();
    let before = state_binding(root, "checkout", &argv).expect("binding");
    assert!(
        !before.contains("unresolved:"),
        "a SHA-256 target must RESOLVE, not bind as unresolved: {before}"
    );
    assert_eq!(
        before,
        state_binding(root, "checkout", &argv).expect("binding"),
        "an unmoved target must bind identically"
    );

    // Re-point `moved` only; HEAD stays on master and the index is clean.
    git(root, &["checkout", "-q", "moved"]);
    git(root, &["commit", "-q", "--allow-empty", "-m", "move"]);
    git(root, &["checkout", "-q", "master"]);
    assert_ne!(
        before,
        state_binding(root, "checkout", &argv).expect("binding"),
        "moving the target branch must invalidate the preview token"
    );
}

/// A failed merge-state comparison after publication must not clear a
/// replacement marker. Clearing an identical or already missing one is OK.
#[test]
fn test_merge_cleanup_preserves_a_replaced_marker() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("MERGE_HEAD");
    let original = format!("{}\n", "1".repeat(40));
    let replacement = format!("{}\n", "2".repeat(40));
    let merge = MergeHead {
        path: path.clone(),
        contents: original.clone(),
    };

    std::fs::write(&path, &replacement).unwrap();
    let error = merge.clear_if_unchanged().unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), replacement);

    std::fs::write(&path, original).unwrap();
    merge.clear_if_unchanged().unwrap();
    assert!(!path.exists());
    merge.clear_if_unchanged().unwrap();
}

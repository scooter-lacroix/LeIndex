//! Regression tests for staging enumeration, filtering, and literal paths.

use super::super::git_apply_test_support::{git, git_out, scratch};
use super::*;
use serde_json::json;

#[test]
fn test_bulk_staging_uses_worktree_deletions_not_index_deletions() {
    let repo = scratch();
    let root = repo.path();
    std::fs::write(root.join("already.txt"), "index-side\n").unwrap();
    std::fs::write(root.join("missing.txt"), "worktree-side\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "seed both paths"]);
    git(root, &["rm", "-q", "--", "already.txt"]);
    std::fs::remove_file(root.join("missing.txt")).unwrap();
    std::fs::write(root.join("new.txt"), "new\n").unwrap();

    let outcome = staging_outcome(root, &json!({ "paths": ["."] })).unwrap();
    assert!(outcome.staged.iter().any(|path| path == "missing.txt"));
    assert!(outcome.staged.iter().any(|path| path == "new.txt"));
    assert!(!outcome.staged.iter().any(|path| path == "already.txt"));
    let argv = add_argv(&outcome);
    let args: Vec<_> = argv.iter().map(String::as_str).collect();
    git(root, &args);
    let staged = git_out(root, &["diff", "--cached", "--name-only"]);
    assert!(staged.status.success());
    assert_eq!(
        String::from_utf8(staged.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["already.txt", "missing.txt", "new.txt"]
    );
}

#[test]
fn test_staging_refuses_an_unavailable_or_incomplete_index_inventory() {
    let non_repo = tempfile::tempdir().unwrap();
    let refused = match staging_outcome(non_repo.path(), &json!({ "paths": ["."] })) {
        Ok(_) => panic!("must not plan against an unavailable index"),
        Err(error) => error,
    };
    assert!(refused.message.contains("git staging inventory"));
    assert!(parse_staging_inventory(b"H 100644 oid 0\tf.txt").is_err());
    assert!(parse_staging_inventory(b"H 100644\tf.txt\0").is_err());
}

#[test]
fn test_an_incomplete_ignore_request_is_not_a_negative_answer() {
    use std::process::{Command, Stdio};

    // Listing tests exits successfully without reading stdin. A successful
    // process exit alone cannot prove the request made it across the pipe.
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--list", "--exact", "no_matching_tests"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let err = run_check_ignore(child, stdin, stdout, vec![0; 2 * 1024 * 1024])
        .expect_err("a short write must fail closed");
    assert!(err.message.contains("writing git check-ignore's input"));
}

#[test]
fn test_bulk_staging_keeps_a_gitlink_atomic() {
    let source = scratch();
    let repo = scratch();
    let root = repo.path();
    git(
        root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--",
            source.path().to_str().unwrap(),
            "module",
        ],
    );
    git(root, &["commit", "-q", "-m", "add submodule"]);
    let module = root.join("module");
    std::fs::write(module.join("f.txt"), "submodule update\n").unwrap();
    git(&module, &["add", "--", "f.txt"]);
    git(&module, &["commit", "-q", "-m", "update submodule"]);
    std::fs::write(root.join("outer.txt"), "parent update\n").unwrap();

    let outcome = staging_outcome(root, &json!({ "paths": ["."] })).unwrap();
    assert!(outcome.staged.iter().any(|path| path == "module"));
    assert!(outcome.staged.iter().any(|path| path == "outer.txt"));
    assert!(
        !outcome
            .staged
            .iter()
            .any(|path| path.starts_with("module/"))
    );
    let argv = add_argv(&outcome);
    let args: Vec<_> = argv.iter().map(String::as_str).collect();
    git(root, &args);
    let staged = git_out(root, &["diff", "--cached", "--name-only"]);
    assert!(staged.status.success());
    assert_eq!(
        String::from_utf8(staged.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["module", "outer.txt"]
    );

    let exact = staging_outcome(root, &json!({ "paths": ["module"] })).unwrap();
    assert_eq!(exact.staged, ["module"]);
    let rejected = match staging_outcome(root, &json!({ "paths": ["module/f.txt"] })) {
        Ok(_) => panic!("must not stage a child path through a gitlink"),
        Err(error) => error,
    };
    assert!(rejected.message.contains("inside a Git submodule"));
}

/// CodeRabbit round 8 (id 4691119051): bulk discovery walked the
/// filesystem, so an IGNORED file such as `dist/bundle.js` was named
/// explicitly in the argv — and `git add` REJECTS an explicitly named
/// ignored path ("Use -f if you really want to add it"), so an ordinary
/// `paths:["."]` failed outright.
#[test]
fn test_bulk_staging_skips_git_ignored_files() {
    let repo = scratch();
    let root = repo.path();
    git(root, &["config", "commit.gpgSign", "false"]);
    std::fs::write(root.join(".gitignore"), "dist/\n").unwrap();
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-q", "-m", "ignore"]);
    std::fs::create_dir_all(root.join("dist")).unwrap();
    std::fs::write(root.join("dist/bundle.js"), "built\n").unwrap();
    std::fs::write(root.join("src_new.rs"), "fn a() {}\n").unwrap();

    let outcome = staging_outcome(root, &json!({ "paths": ["."] })).unwrap();
    assert!(
        !outcome.staged.iter().any(|path| path.starts_with("dist/")),
        "an ignored file must never be named explicitly: {:?}",
        outcome.staged
    );
    assert!(
        outcome.staged.iter().any(|path| path == "src_new.rs"),
        "a non-ignored file must still be staged: {:?}",
        outcome.staged
    );
    let argv = add_argv(&outcome);
    assert!(
        !argv.iter().any(|arg| arg.starts_with("dist/")),
        "the argv must not carry the ignored path: {argv:?}"
    );
}

/// CodeRabbit round 8 (id 4691119058): `--` stops OPTION parsing, not
/// PATHSPEC expansion. A file literally named `*` would make
/// `git add -- "*"` stage everything — including a `.env` the guardrail
/// just excluded. Literal pathspec mode makes each name mean itself.
#[test]
fn test_add_argv_uses_literal_pathspecs_so_a_star_filename_is_not_a_wildcard() {
    let outcome = StagingOutcome {
        staged: vec!["*".to_string(), "src/lib.rs".to_string()],
        excluded: vec![(".env".to_string(), "likely secret")],
        warnings: Vec::new(),
    };
    let argv = add_argv(&outcome);
    assert_eq!(
        argv.first().map(String::as_str),
        Some("--literal-pathspecs"),
        "the global option must precede the subcommand: {argv:?}"
    );
    assert_eq!(argv.get(1).map(String::as_str), Some("add"));
    assert!(
        !argv.iter().any(|arg| arg == ".env"),
        "the excluded secret must not appear: {argv:?}"
    );

    // Prove the difference against real git: without literal mode the
    // wildcard matches every path; with it, only the literal file.
    let repo = scratch();
    let root = repo.path();
    git(root, &["config", "commit.gpgSign", "false"]);
    // A file literally named `*` — the case that turns the argv item into
    // a wildcard if literal mode is dropped.
    std::fs::write(root.join("*"), "star\n").unwrap();
    std::fs::write(root.join("other.rs"), "changed\n").unwrap();
    git(root, &["add", "--", "*"]);
    git(root, &["commit", "-q", "-m", "star"]);
    std::fs::write(root.join("*"), "star2\n").unwrap();
    std::fs::write(root.join("other.rs"), "changed2\n").unwrap();
    git(root, &["reset", "-q"]);
    let run = |args: &[&str]| git_out(root, args);
    // The bug: a bare `add -- "*"` stages BOTH files.
    let wildcard = run(&["add", "--", "*"]);
    assert!(wildcard.status.success());
    let cached = run(&["diff", "--cached", "--name-only"]);
    let listed = String::from_utf8_lossy(&cached.stdout).to_string();
    assert!(
        listed.contains("other.rs"),
        "precondition: the wildcard form stages an unrelated file: {listed}"
    );
    // The fix: only the literal `*` file.
    git(root, &["reset", "-q"]);
    let literal_argv = add_argv(&StagingOutcome {
        staged: vec!["*".to_string()],
        excluded: Vec::new(),
        warnings: Vec::new(),
    });
    let literal_args: Vec<&str> = literal_argv.iter().map(String::as_str).collect();
    let literal = run(&literal_args);
    assert!(
        literal.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&literal.stderr)
    );
    let cached = run(&["diff", "--cached", "--name-only"]);
    let listed = String::from_utf8_lossy(&cached.stdout).to_string();
    assert!(
        !listed.contains("other.rs"),
        "literal mode must not touch the unrelated file: {listed}"
    );
}

/// CodeRabbit round 8 (id 4691119046): when the walk stops on its budget
/// or depth limit it never ENTERS the remaining subtree, so `skipped`
/// stays 0 and the response claimed a complete bulk add.
#[test]
fn test_bulk_staging_warns_when_enumeration_is_incomplete() {
    let repo = scratch();
    let root = repo.path();
    // 20 nested directories exceed the walk's depth cap of 16.
    let mut deep = root.to_path_buf();
    for index in 0..20 {
        deep = deep.join(format!("d{index}"));
    }
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("buried.rs"), "fn deep() {}\n").unwrap();

    let outcome = staging_outcome(root, &json!({ "paths": ["."] })).unwrap();
    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| warning.contains("INCOMPLETE")),
        "an incomplete walk must say so: {:?}",
        outcome.warnings
    );
}

#[test]
fn test_staging_includes_deleted_tracked_files() {
    let repo = scratch();
    let root = repo.path();
    git(root, &["config", "commit.gpgSign", "false"]);
    std::fs::write(root.join("keep.txt"), "b\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "two"]);
    // Modify one tracked file and delete another from the worktree.
    std::fs::write(root.join("f.txt"), "changed\n").unwrap();
    std::fs::remove_file(root.join("keep.txt")).unwrap();

    // Bulk: the walk finds f.txt; git's inventory must add keep.txt.
    let outcome = staging_outcome(root, &serde_json::json!({ "paths": ["."] })).unwrap();
    assert!(
        outcome.staged.iter().any(|p| p == "f.txt"),
        "modified file staged: {:?}",
        outcome.staged
    );
    assert!(
        outcome.staged.iter().any(|p| p == "keep.txt"),
        "deleted tracked file must be staged for removal: {:?}",
        outcome.staged
    );

    // Explicit: the deleted path is accepted although it no longer exists.
    let outcome = staging_outcome(root, &serde_json::json!({ "paths": ["./keep.txt"] })).unwrap();
    assert_eq!(outcome.staged, vec!["./keep.txt".to_string()]);

    // A deleted path scoped to a subdirectory only picks deletions there.
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/g.txt"), "g\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "three"]);
    std::fs::remove_file(root.join("sub/g.txt")).unwrap();
    for scope in ["sub", "./sub", "sub/"] {
        let outcome = staging_outcome(root, &serde_json::json!({ "paths": [scope] })).unwrap();
        assert!(
            outcome.staged.iter().any(|p| p == "sub/g.txt"),
            "{scope}: {:?}",
            outcome.staged
        );
        assert!(
            !outcome.staged.iter().any(|p| p == "keep.txt"),
            "{scope}: deletion outside the requested directory must not be staged: {:?}",
            outcome.staged
        );
    }

    // Containment is still enforced: a nonexistent path that is NOT a
    // tracked deletion, or one that traverses out, is rejected.
    let rejected = |paths: serde_json::Value| match staging_outcome(root, &paths) {
        Err(error) => error.message,
        Ok(_) => panic!("{paths} must be rejected"),
    };
    assert!(
        rejected(serde_json::json!({ "paths": ["ghost.txt"] }))
            .contains("not a path inside this project")
    );
    assert!(
        rejected(serde_json::json!({ "paths": ["../outside"] }))
            .contains("not a path inside this project")
    );
}
#[test]
fn test_secret_names_are_classified() {
    assert!(is_secret_path(".env"));
    assert!(is_secret_path("config/.env.production"));
    assert!(is_secret_path("server.pem"));
    assert!(is_secret_path("keys/id_rsa"));
    assert!(is_secret_path("client.key"));
    assert!(is_secret_path("credentials/google.json"));
    // A `secrets/` directory is sensitive regardless of the basename —
    // the doc promised it; the predicate used to check only
    // `credentials` (Codex round 4, C4-3).
    assert!(is_secret_path("secrets/prod-token.txt"));
    assert!(is_secret_path("deploy/Secrets/api.json"));
    assert!(is_secret_path("my_secret_notes.txt"));
    assert!(!is_secret_path("src/key.rs"));
    assert!(!is_secret_path("environment.rs"));
    // A basename that merely STARTS with the directory word is not a
    // directory: `secretary/` and `credentials-old/` hold no secrets.
    assert!(!is_secret_path("secretary/notes.txt"));
    assert!(!is_secret_path("credentials-old/notes.txt"));
}

#[test]
fn test_runtime_artifacts_are_classified() {
    assert!(is_runtime_artifact(".maestro/operations/1-lock/lock"));
    assert!(is_runtime_artifact(".maestro/operations/9x/lock"));
    assert!(is_runtime_artifact("selection.json"));
    assert!(is_runtime_artifact("initializer.json"));
    assert!(is_runtime_artifact("deep/nested/target/debug/blob"));
    assert!(is_runtime_artifact("logs/server.log"));
    assert!(!is_runtime_artifact("src/lock.rs"));
    assert!(!is_runtime_artifact("selection_reader.rs"));
    assert!(!is_runtime_artifact("initializer.rs"));
}

#[test]
fn test_staging_report_excludes_and_warns_on_bulk_add() {
    let repo = scratch();
    let root = repo.path();
    std::fs::write(root.join(".env"), "TOKEN=x\n").unwrap();
    std::fs::write(root.join("keep.rs"), "fn a() {}\n").unwrap();
    std::fs::create_dir_all(root.join(".maestro/operations/j1")).unwrap();
    std::fs::write(root.join(".maestro/operations/j1/lock"), "1").unwrap();

    let outcome = staging_outcome(root, &serde_json::json!({ "paths": ["."] })).unwrap();
    assert!(outcome.staged.contains(&"keep.rs".to_string()));
    assert!(
        !outcome.staged.iter().any(|p| p == ".env"),
        "{:?}",
        outcome.staged
    );
    assert!(
        !outcome
            .staged
            .iter()
            .any(|p| p.contains(".maestro/operations")),
        "{:?}",
        outcome.staged
    );
    assert!(
        outcome
            .excluded
            .iter()
            .any(|(p, r)| p == ".env" && *r == "likely secret")
    );
    assert!(
        outcome
            .excluded
            .iter()
            .any(|(p, r)| p.ends_with("/lock") && *r == "runtime artefact")
    );
    assert!(outcome.warnings.iter().any(|w| w.contains(".env")));
}

#[test]
fn test_explicit_secret_path_overrides_the_exclusion_with_a_warning() {
    let repo = scratch();
    let root = repo.path();
    std::fs::write(root.join(".env"), "TOKEN=x\n").unwrap();
    let outcome = staging_outcome(root, &serde_json::json!({ "paths": [".env"] })).unwrap();
    assert_eq!(outcome.staged, vec![".env".to_string()]);
    assert!(outcome.warnings.iter().any(|w| w.contains(".env")));
}

#[test]
fn test_allow_sensitive_stages_directory_discovered_secrets() {
    let repo = scratch();
    let root = repo.path();
    std::fs::write(root.join(".env"), "TOKEN=x\n").unwrap();
    let outcome = staging_outcome(
        root,
        &serde_json::json!({ "paths": ["."], "allow_sensitive": true }),
    )
    .unwrap();
    assert!(outcome.staged.contains(&".env".to_string()));
    assert!(outcome.excluded.is_empty());
}

#[test]
fn test_large_and_binary_files_are_warned() {
    let repo = scratch();
    let root = repo.path();
    std::fs::write(root.join("big.bin"), [0u8; 1024 * 1024 + 42]).unwrap();
    let outcome = staging_outcome(root, &serde_json::json!({ "paths": ["big.bin"] })).unwrap();
    assert!(
        outcome
            .warnings
            .iter()
            .any(|w| w.contains("MiB") && w.contains("big.bin"))
    );
    assert!(outcome.warnings.iter().any(|w| w.contains("binary")));
}

/// #2 (4697090116): `check-ignore` echoes matches to stdout while still
/// reading stdin, so writing a large payload to completion before reading
/// stdout deadlocks once both pipes fill. A bulk add of many ignored
/// paths must complete, not hang.
#[test]
fn test_a_large_ignored_payload_does_not_deadlock_the_ignore_probe() {
    const CHILD_ROOT: &str = "LEINDEX_SELF_TEST_IGNORE_CHILD_ROOT";
    const RECEIPT: &str = "ignore-probe-passed";
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = Path::new(&root);
        assert_large_ignore_plan(root);
        std::fs::write(root.join(RECEIPT), "").expect("record that the child ran the assertions");
        return;
    }
    let repo = scratch();
    let root = repo.path();
    git(root, &["config", "commit.gpgSign", "false"]);
    // Enough ignored BYTES to fill both pipes several times over, but FEW
    // enough ENTRIES that the walk's budget is never exhausted.
    //
    // This used 4000 short paths. That did fill the pipes, but `expand_paths`
    // caps a directory walk at 2000 entries, so whether `keep.txt` was
    // enumerated depended on `readdir` order — the test passed locally and
    // failed on CI with "a kept file must still be staged: []". A budget-exhausted
    // walk is the documented, warned-about behaviour, so the fixture is what
    // was wrong: 1200 long names produce the same pipe pressure with 1201
    // entries, comfortably inside the cap in every ordering.
    std::fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
    let ignored_dir = root.join("ignored");
    std::fs::create_dir_all(&ignored_dir).unwrap();
    for i in 0..1_200 {
        let name = format!("{i:0>4}-{}.bin", "x".repeat(60));
        std::fs::write(ignored_dir.join(name), "x\n").unwrap();
    }
    std::fs::write(root.join("keep.txt"), "keep\n").unwrap();

    // Timing out a Tokio spawn_blocking handle would leave the blocking
    // worker running and keep the runtime alive. Terminate the test process
    // itself instead; the parent owns the fixture and can still clean it up.
    let (_, module) = module_path!()
        .split_once("::")
        .expect("crate-qualified module");
    let test = format!("{module}::test_a_large_ignored_payload_does_not_deadlock_the_ignore_probe");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &test, "--test-threads=1"])
        .env(CHILD_ROOT, root)
        .spawn()
        .expect("start the ignore probe regression child");
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                assert!(status.success(), "ignore probe child failed: {status}");
                break;
            }
            Ok(None) if started.elapsed() < Duration::from_secs(30) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("ignore probe child did not complete: {other:?}");
            }
        }
    }
    assert!(
        root.join(RECEIPT).is_file(),
        "did not run child test {test}"
    );
}

fn assert_large_ignore_plan(root: &Path) {
    let outcome = staging_outcome(root, &json!({ "paths": ["."] })).expect("staging outcome");
    assert!(
        !outcome.staged.iter().any(|p| p.starts_with("ignored/")),
        "an ignored file must never be staged: {:?}",
        outcome.staged
    );
    assert!(
        outcome.staged.iter().any(|p| p == "keep.txt"),
        "a kept file must still be staged: {:?}",
        outcome.staged
    );
}

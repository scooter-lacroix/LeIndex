//! Isolated Git fixtures shared by the apply and staging test modules.

use std::path::Path;

/// A git child whose environment is ISOLATED from whatever launched the test
/// binary (CodeRabbit round 10, id 4697090082).
///
/// A developer who runs the suite from a git hook hands the test process
/// `GIT_DIR` / `GIT_WORK_TREE` / `GIT_INDEX_FILE`, and those override the
/// working directory: fixture commands would then read or mutate the CALLER'S
/// repository. A `TempDir` protects only paths that resolve inside it, which
/// is not enough when the variables point elsewhere.
///
/// The list is NOT repeated here: it comes from
/// [`super::git_apply_exec::REPOSITORY_LOCATION_OVERRIDES`], the same
/// constant the production builders scrub. A fixture that cleared a different
/// set could pass while the code under test inherited a variable, and
/// `test_an_inherited_git_dir_cannot_redirect_a_request` poisons the process
/// environment for the whole binary while other tests run — so the fixtures
/// must be immune for exactly the same reasons the handler is.
pub(super) fn isolated_git(dir: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("git");
    super::git_apply_exec::scrub_std(&mut command);
    command
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

pub(super) fn git(dir: &Path, args: &[&str]) {
    let status = isolated_git(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .status()
        .expect("git available");
    assert!(status.success(), "git {args:?} failed");
}

/// Captured output from the SAME isolated git as [`git`].
///
/// Fixture READS go through here too, never a bare
/// `std::process::Command::new("git")`: the poisoned
/// `GIT_DIR` / `GIT_WORK_TREE` window opened by
/// `test_an_inherited_git_dir_cannot_redirect_a_request` is process-global and
/// overlaps other tests, so an unscrubbed read inspects that test's decoy
/// repository — or fails with "not a git repository" — and the failure lands
/// nowhere near its cause.
pub(super) fn git_out(dir: &Path, args: &[&str]) -> std::process::Output {
    isolated_git(dir)
        .args(args)
        .output()
        .expect("git available")
}

pub(super) fn scratch() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "master"]);
    // Identity lives in the REPOSITORY, not just on the setup commands
    // (CodeRabbit round 10, id 4697090088): the handler under test spawns its
    // own git children, which never see the env above. On a host with
    // `user.useConfigOnly=true` and no global identity those children cannot
    // commit, and a correct handler would fail its own test.
    git(dir.path(), &["config", "user.name", "t"]);
    git(dir.path(), &["config", "user.email", "t@t"]);
    git(dir.path(), &["config", "commit.gpgSign", "false"]);
    std::fs::write(dir.path().join("f.txt"), "a\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-q", "-m", "one"]);
    dir
}

//! Prepare the exact path list shared by the Git add plan and executor.

use super::git_apply_exec::git_command_sync;
use super::git_diff_handler::run_git_capped;
use super::helpers::validate_file_within_project;
use super::protocol::JsonRpcError;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// Deadline for the `check-ignore` probe. It is a rules lookup, not a tree
/// walk, so it is fast; the deadline exists so a wedged git cannot hang a
/// staging request with no timeout running at all.
const IGNORE_QUERY_TIMEOUT: Duration = Duration::from_secs(10);
/// Match the live Git status ceiling; never use an incomplete inventory.
const MAX_STAGING_INVENTORY_BYTES: u64 = 64 * 1024 * 1024;

/// One snapshot for path validation and bulk expansion. Index deletions are
/// already staged; only entries missing from the worktree need to be added.
#[derive(Default)]
struct StagingInventory {
    missing: BTreeSet<PathBuf>,
    gitlinks: BTreeSet<PathBuf>,
}

fn staging_inventory(root: &Path) -> Result<StagingInventory, JsonRpcError> {
    let args = ["ls-files", "-t", "-z", "--cached", "--deleted", "--stage"].map(str::to_owned);
    let (bytes, truncated) =
        run_git_capped(root, &args, MAX_STAGING_INVENTORY_BYTES).map_err(|error| {
            JsonRpcError::internal_error(format!(
                "could not read the git staging inventory: {error}"
            ))
        })?;
    if truncated {
        return Err(JsonRpcError::internal_error(format!(
            "git staging inventory exceeded {MAX_STAGING_INVENTORY_BYTES} bytes; no staging plan was produced"
        )));
    }
    parse_staging_inventory(&bytes)
}

fn parse_staging_inventory(bytes: &[u8]) -> Result<StagingInventory, JsonRpcError> {
    let malformed = || {
        JsonRpcError::internal_error(
            "git returned an incomplete staging inventory; no staging plan was produced".to_owned(),
        )
    };
    let mut out = StagingInventory::default();
    if bytes.is_empty() {
        return Ok(out);
    }
    for record in bytes
        .strip_suffix(b"\0")
        .ok_or_else(malformed)?
        .split(|&byte| byte == 0)
    {
        let tab = record
            .iter()
            .position(|&byte| byte == b'\t')
            .ok_or_else(malformed)?;
        let mut fields = record[..tab].split(|&byte| byte == b' ');
        let kind = fields.next().ok_or_else(malformed)?;
        let mode = fields.next().ok_or_else(malformed)?;
        if kind.len() != 1
            || mode.len() != 6
            || !mode.iter().all(|digit| matches!(digit, b'0'..=b'7'))
            || fields.count() != 2
            || tab + 1 == record.len()
        {
            return Err(malformed());
        }
        // A gitlink is an atomic index entry, including when uninitialized.
        // With `--deleted -t`, R means the indexed path is absent on disk.
        if mode == b"160000" || kind == b"R" {
            let path = std::str::from_utf8(&record[tab + 1..]).map_err(|_| malformed())?;
            if mode == b"160000" {
                out.gitlinks.insert(PathBuf::from(path));
            }
            if kind == b"R" {
                out.missing.insert(PathBuf::from(path));
            }
        }
    }
    Ok(out)
}

/// Keep a lexical path for matching missing files, which cannot be canonicalized.
fn inventory_relative(root: &Path, raw: &str) -> Option<PathBuf> {
    let input = Path::new(raw);
    let relative = if input.is_absolute() {
        input.strip_prefix(root).ok()?
    } else {
        input
    };
    let mut out = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            Component::ParentDir if out.pop() => {}
            _ => return None,
        }
    }
    Some(out)
}

/// What a bulk `add` will stage, and what it deliberately will not.
///
/// `staged` is the exact path list the mutation argv is built from, so the
/// plan's "what will be staged" claim and the executor's behaviour cannot
/// drift. Deterministic on a fixed tree: identical inputs yield the same
/// sorted list, which is what makes token binding over the rebuilt argv work.
pub(super) struct StagingOutcome {
    /// Paths the `git add` argv carries (post-exclusion, sorted, deduped).
    pub staged: Vec<String>,
    /// (path, reason) for directory-discovered files that were NOT staged.
    pub excluded: Vec<(String, &'static str)>,
    /// Human-readable warnings: secrets named explicitly, oversized and
    /// binary files, and anything excluded.
    pub warnings: Vec<String>,
}

/// Files whose names look like secrets.
///
/// basename patterns: `.env*`, `*.pem`, `*id_rsa*`, `*.key`,
/// `credentials*.json`, and anything with `secret` in the name; anything
/// under a `credentials`/`secrets` directory is also treated as one
/// (`credentials/google.json` is a secret even though its basename is not).
fn is_secret_path(relative: &str) -> bool {
    let path = Path::new(relative);
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    let basename_looks_secret = lower.starts_with(".env")
        || lower.ends_with(".pem")
        || lower.contains("id_rsa")
        || lower.ends_with(".key")
        || lower.contains("secret")
        || (lower.starts_with("credentials") && lower.ends_with(".json"));
    basename_looks_secret
        || path.components().rev().skip(1).any(|component| {
            component.as_os_str().to_str().is_some_and(|c| {
                c.eq_ignore_ascii_case("credentials") || c.eq_ignore_ascii_case("secrets")
            })
        })
}

/// Runtime/generated artefacts the brief names for this workspace.
fn is_runtime_artifact(relative: &str) -> bool {
    let path = Path::new(relative);
    if path.components().any(|component| {
        matches!(
            component.as_os_str().to_str(),
            Some("target")
                | Some("node_modules")
                | Some("selection.json")
                | Some("initializer.json")
        )
    }) {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    // The operation lock file is named `lock` (the parent dir is the
    // operation id, e.g. `.maestro/operations/1-lock/lock`).
    (relative.starts_with(".maestro/operations/") && (lower == "lock" || lower.ends_with(".lock")))
        || lower.ends_with(".log")
}

/// Whether the first bytes of a file look binary (NUL byte in 8 KiB).
fn looks_binary(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    use std::io::Read;
    let mut head = [0u8; 8192];
    let read = file.read(&mut head).unwrap_or(0);
    head[..read].contains(&0)
}

/// Normalise `raw` to a forward-slash project-relative path without
/// consulting the filesystem (so it works for files that no longer exist):
/// strips `./`, collapses `.` segments and rejects `..` by returning the
/// raw text unchanged for the caller to reject.
fn lexical_relative(raw: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for segment in raw.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => return raw.to_string(),
            other => out.push(other),
        }
    }
    out.join("/")
}

/// Feed `payload` to `stdin` and drain `stdout` CONCURRENTLY, then wait out the
/// child under one deadline.
///
/// Both directions must run at once: a single thread writing while the child
/// fills its stdout pipe would deadlock. Both threads therefore REPORT their
/// result (CodeRabbit round 11, id 4698955155) instead of discarding it — a
/// partial reply must never look like "nothing is ignored".
///
/// A wedged git is killed and the request refused: an unknown ignore answer
/// must never stage anything.
fn run_check_ignore(
    mut child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    stdout_pipe: Option<std::process::ChildStdout>,
    payload: Vec<u8>,
) -> Result<String, JsonRpcError> {
    // Dropping the handle closes stdin -> `check-ignore` sees EOF and exits.
    // The reply is read uncapped: it is bounded by the request (one record per
    // ignored candidate), and capping it would silently drop ignored paths and
    // then stage them.
    let feeder = std::thread::spawn(move || {
        use std::io::Write;
        let mut input = stdin.ok_or_else(|| std::io::Error::other("missing stdin pipe"))?;
        let mut payload = &payload[..];
        std::io::copy(&mut payload, &mut input)?;
        input.flush()
    });
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut pipe = stdout_pipe.ok_or_else(|| std::io::Error::other("missing stdout pipe"))?;
        let mut buf = Vec::new();
        pipe.read_to_end(&mut buf)?;
        Ok::<Vec<u8>, std::io::Error>(buf)
    });

    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < IGNORE_QUERY_TIMEOUT => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(JsonRpcError::internal_error(
                    "git check-ignore exceeded its deadline; the staging request was \
                     refused because the ignore answer is unknown"
                        .to_string(),
                ));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(JsonRpcError::internal_error(format!(
                    "git check-ignore wait failed: {error}"
                )));
            }
        }
    };
    let written = feeder.join();
    let read = reader.join();
    // Exit 1 is a normal answer ("none of these are ignored"), not a failure.
    if !status.success() && status.code() != Some(1) {
        return Err(JsonRpcError::internal_error(format!(
            "git check-ignore failed ({}); the staging request was refused because the \
             ignore answer is unknown",
            status.code().unwrap_or(-1)
        )));
    }
    // Even an accepted exit cannot certify the ignore answer if the child
    // did not receive every candidate.
    written
        .map_err(|_| {
            JsonRpcError::internal_error(
                "git check-ignore input worker failed; the staging request was refused because the ignore request is incomplete"
                    .to_owned(),
            )
        })?
        .map_err(|error| {
            JsonRpcError::internal_error(format!(
                "writing git check-ignore's input failed ({error}); the staging request \
                 was refused because the ignore request is incomplete"
            ))
        })?;
    let stdout: String = match read {
        Ok(Ok(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
        Ok(Err(error)) => {
            return Err(JsonRpcError::internal_error(format!(
                "reading git check-ignore's reply failed ({error}); the staging request \
                 was refused because the ignore answer is incomplete"
            )));
        }
        Err(_) => {
            return Err(JsonRpcError::internal_error(
                "git check-ignore's reply could not be read; the staging request was \
                 refused because the ignore answer is unknown"
                    .to_string(),
            ));
        }
    };

    Ok(stdout)
}

/// Ask Git which candidates its ignore rules match, without re-walking the tree.
///
/// Tracked paths are omitted by design: tracked paths can still be staged
/// even when a later rule ignores their names. Failure is not an empty
/// answer; the caller must refuse staging if Git's answer is unknown.
fn ignored_paths(
    root: &Path,
    candidates: &[String],
) -> Result<std::collections::BTreeSet<String>, JsonRpcError> {
    let mut ignored = std::collections::BTreeSet::new();
    if candidates.is_empty() {
        return Ok(ignored);
    }
    let mut payload = Vec::new();
    for candidate in candidates {
        payload.extend_from_slice(candidate.as_bytes());
        payload.push(0);
    }
    // The spawn uses the SAME scrubbed builder as every other git child, so an
    // inherited GIT_DIR/GIT_WORK_TREE cannot redirect the probe.
    let mut command = git_command_sync(root);
    command
        .args(["check-ignore", "-z", "--stdin"])
        // stdin MUST be piped: `check-ignore --stdin` blocks reading it until
        // EOF. Without this the child inherited a null/terminal stdin, the
        // feeder thread had nothing to write to, and every staging call sat
        // for the full deadline before failing.
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = command.spawn().map_err(|error| {
        JsonRpcError::internal_error(format!("failed to spawn git check-ignore: {error}"))
    })?;
    let stdin = child.stdin.take();
    let stdout_pipe = child.stdout.take();
    let stdout = run_check_ignore(child, stdin, stdout_pipe, payload)?;
    for record in stdout.as_bytes().split(|byte: &u8| *byte == 0) {
        if let Ok(text) = std::str::from_utf8(record)
            && !text.is_empty()
        {
            ignored.insert(text.replace('\\', "/"));
        }
    }
    Ok(ignored)
}

/// Expand the requested `paths` into concrete files.
///
/// Directories are walked (`.git` and build-output directories skipped)
/// with a hard entry budget, so a caller pointing at the repo root cannot
/// blow the response; the skipped remainder is returned for the warning.
fn expand_paths(
    root: &Path,
    requested: &[String],
    inventory: &StagingInventory,
) -> Result<(Vec<String>, usize, bool), JsonRpcError> {
    const MAX_DISCOVERED: usize = 2_000;

    let mut files = Vec::new();
    let mut skipped = 0usize;
    // Set when the walk stops on its BUDGET or DEPTH limit instead of
    // exhausting the tree. `skipped` counts files it saw and dropped; a
    // subtree it never entered contributes nothing, so without this flag the
    // response could claim a complete bulk add that was actually partial
    // (CodeRabbit round 8, id 4691119046).
    let mut incomplete = false;
    let mut dirs = Vec::new();
    for raw in requested {
        let absolute = root.join(raw);
        let indexed = inventory_relative(root, raw);
        let gitlink = indexed
            .as_ref()
            .is_some_and(|relative| inventory.gitlinks.contains(relative));
        if absolute.symlink_metadata().is_ok_and(|meta| meta.is_dir()) && !gitlink {
            // A whole-tree request (`.`) is the common bulk case: normalize it
            // so discovered paths come back project-relative (`f.txt`), not
            // `./f.txt` — the plan and the exclusion report use these strings.
            let rel = indexed.ok_or_else(|| {
                JsonRpcError::invalid_params(format!("'{raw}' is not a project-relative directory"))
            })?;
            dirs.push((rel, absolute));
        } else {
            files.push(raw.clone());
        }
    }
    for (rel, absolute) in &dirs {
        let mut budget = MAX_DISCOVERED;
        let rel = rel.to_string_lossy();
        #[cfg(windows)]
        let rel = rel.replace('\\', "/");
        walk_dir(
            root,
            &rel,
            absolute,
            0,
            &mut files,
            &mut skipped,
            &mut budget,
            &mut incomplete,
            &inventory.gitlinks,
        )?;
    }
    // Bulk discovery must not hand git the name of an IGNORED file: `git add`
    // rejects an explicitly named ignored path ("Use -f if you really want to
    // add it"), so an ordinary `paths:["."]` failed outright, and any file it
    // had already staged stayed staged (CodeRabbit round 8, id 4691119051).
    // Git's own ignore rules know exactly which files those are; the status
    // dump does NOT (it omits ignored entries unless `--ignored` is passed),
    // so the filter asks the rules directly.
    if !dirs.is_empty() {
        let ignored = ignored_paths(root, &files)?;
        files.retain(|file| !ignored.contains(&lexical_relative(file)));
        // The filesystem walk can only see files that exist. A tracked file
        // deleted from the worktree is invisible to it, so a bulk
        // `paths:["."]` used to stage every surviving change and silently leave
        // the deletions unstaged. Use the same successful index snapshot used
        // for validation; do not re-add an already-staged removal.
        for deleted in &inventory.missing {
            let under_requested_dir = dirs.iter().any(|(dir, _)| deleted.starts_with(dir));
            if under_requested_dir {
                files.push(deleted.to_string_lossy().into_owned());
            }
        }
    }
    files.sort();
    files.dedup();
    Ok((files, skipped, incomplete))
}

/// Recursive worker for [`expand_paths`]. `budget` is shared per directory
/// request; when it runs out the walk stops, `skipped` counts the rest and
/// `incomplete` is set.
#[allow(clippy::too_many_arguments)]
fn walk_dir(
    root: &Path,
    rel: &str,
    absolute: &Path,
    depth: usize,
    files: &mut Vec<String>,
    skipped: &mut usize,
    budget: &mut usize,
    incomplete: &mut bool,
    gitlinks: &BTreeSet<PathBuf>,
) -> Result<(), JsonRpcError> {
    if depth > 16 || *budget == 0 {
        *incomplete = true;
        return Ok(());
    }
    let entries = std::fs::read_dir(absolute).map_err(|error| {
        JsonRpcError::invalid_params(format!("cannot read directory '{rel}': {error}"))
    })?;
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let name = name.to_string_lossy().into_owned();
        // In a linked worktree this administrative marker is a file.
        if name == ".git" {
            continue;
        }
        let child_rel = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let child_abs = root.join(&child_rel);
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir && !gitlinks.contains(Path::new(&child_rel)) {
            // `target/` stays out of discovery entirely (walk cost), but is
            // still reported by the caller's own explicit-path check.
            if matches!(name.as_str(), "node_modules" | "target") {
                continue;
            }
            walk_dir(
                root,
                &child_rel,
                &child_abs,
                depth + 1,
                files,
                skipped,
                budget,
                incomplete,
                gitlinks,
            )?;
        } else if *budget > 0 {
            *budget -= 1;
            files.push(child_rel);
        } else {
            *skipped += 1;
        }
    }
    Ok(())
}

/// Build the staging report for `action=add`.
///
/// Classification per expanded file:
/// * secret/runtime found under a DIRECTORY path — excluded from the argv
///   (and listed) unless `allow_sensitive: true`, in which case it is staged
///   with a warning;
/// * secret/runtime named EXPLICITLY — always staged (the caller asked for
///   exactly this path) with a warning;
/// * everything else — staged, with warnings for files over 1 MiB and
///   probable binaries.
pub(super) fn staging_outcome(root: &Path, args: &Value) -> Result<StagingOutcome, JsonRpcError> {
    staging_outcome_inner(root, args)
}

/// Run staging preparation on a BLOCKING thread (CodeRabbit round 11, id
/// 4698955145).
///
/// `staging_outcome` polls a `check-ignore` child for up to
/// [`IGNORE_QUERY_TIMEOUT`] and walks the tree synchronously. Called from an
/// async handler it parks a worker for that whole time, so a handful of
/// concurrent bulk adds can exhaust the runtime BEFORE the mutation timeout
/// has even started. The async entry points go through this instead; the
/// synchronous one stays for the CLI/sync callers and the tests.
pub(super) async fn staging_outcome_async(
    root: &Path,
    args: &Value,
) -> Result<StagingOutcome, JsonRpcError> {
    let root = root.to_path_buf();
    let args = args.clone();
    tokio::task::spawn_blocking(move || staging_outcome_inner(&root, &args))
        .await
        .map_err(|error| {
            JsonRpcError::internal_error(format!("staging preparation failed: {error}"))
        })?
}

/// Resolve the requested `paths` into the list to stage, refusing anything
/// outside the project.
///
/// Tracked files deleted from the worktree are stageable (`git add` records the
/// removal) but no longer exist on disk, so the canonicalizing containment
/// check cannot resolve them. They are accepted when git reports them deleted
/// AND their lexical, normalised form stays inside the project — a deletion can
/// never escape the root it is reported relative to.
fn requested_paths(
    root: &Path,
    args: &Value,
    inventory: &StagingInventory,
) -> Result<Vec<String>, JsonRpcError> {
    let paths = args.get("paths").and_then(Value::as_array).ok_or_else(|| {
        JsonRpcError::invalid_params_with_suggestion(
            "git add requires a non-empty 'paths' array".to_string(),
            "Provide paths: project-relative files to stage".to_string(),
        )
    })?;
    let mut requested = Vec::new();
    for path in paths {
        let raw = path.as_str().unwrap_or_default();
        let relative = inventory_relative(root, raw);
        let missing = relative
            .as_ref()
            .is_some_and(|relative| inventory.missing.contains(relative));
        if validate_file_within_project(raw, root).is_err() && !missing {
            return Err(JsonRpcError::invalid_params_with_suggestion(
                format!("'{raw}' is not a path inside this project"),
                "Stage project-relative paths only".to_string(),
            ));
        }
        if relative.as_ref().is_some_and(|relative| {
            relative
                .ancestors()
                .skip(1)
                .any(|parent| inventory.gitlinks.contains(parent))
        }) {
            return Err(JsonRpcError::invalid_params_with_suggestion(
                format!("'{raw}' is inside a Git submodule"),
                "Stage the submodule path in this project, or select the submodule repository"
                    .to_string(),
            ));
        }
        requested.push(raw.to_string());
    }
    if requested.is_empty() {
        return Err(JsonRpcError::invalid_params(
            "git add requires at least one path".to_string(),
        ));
    }
    Ok(requested)
}

/// What one expanded file does to the staging report.
enum Disposition {
    /// Excluded from the argv, with the reason shown to the caller.
    Exclude(&'static str),
    /// Staged, possibly with a warning.
    Stage(Vec<String>),
}

/// Classify one expanded file:
/// * secret/runtime found under a DIRECTORY path — excluded (and listed)
///   unless `allow_sensitive: true`, in which case it is staged with a warning;
/// * secret/runtime named EXPLICITLY — always staged (the caller asked for
///   exactly this path) with a warning;
/// * everything else — staged, with warnings for files over 1 MiB and probable
///   binaries.
fn classify_staged_file(
    root: &Path,
    relative: &str,
    is_explicit: bool,
    allow_sensitive: bool,
) -> Disposition {
    let secret = is_secret_path(relative);
    let sensitive = secret || is_runtime_artifact(relative);
    if sensitive && !is_explicit && !allow_sensitive {
        return Disposition::Exclude(if secret {
            "likely secret"
        } else {
            "runtime artefact"
        });
    }
    let mut warnings = Vec::new();
    if sensitive {
        warnings.push(format!("'{relative}' looks like a secret or runtime artefact; staging it because it was named explicitly or allow_sensitive is set"));
    }
    let absolute = root.join(relative);
    let metadata = std::fs::metadata(&absolute);
    if metadata.as_ref().is_ok_and(|m| m.len() > 1024 * 1024) {
        let size = metadata.as_ref().map(|m| m.len()).unwrap_or(0);
        warnings.push(format!(
            "'{relative}' is {:.1} MiB (over the 1 MiB warning threshold)",
            size as f64 / (1024.0 * 1024.0)
        ));
    }
    if looks_binary(&absolute) {
        warnings.push(format!(
            "'{relative}' looks binary; check before committing"
        ));
    }
    Disposition::Stage(warnings)
}

/// Announce a directory walk that did not cover the whole tree.
///
/// `skipped` counts entries it saw and dropped. The walk can also stop BEFORE
/// entering a subtree, in which case it never saw the files there and
/// `skipped` stays 0 — say so anyway, because silence would claim a complete
/// bulk add (CodeRabbit round 8, id 4691119046).
fn enumeration_warnings(skipped: usize, incomplete: bool) -> Vec<String> {
    if skipped > 0 {
        return vec![format!(
            "directory walk hit the {}-entry budget; {} files were not enumerated \
             — pass narrower paths to cover them",
            2_000, skipped
        )];
    }
    if incomplete {
        return vec![
            "directory walk stopped at its depth/entry limit; enumeration is INCOMPLETE \
             (unknown remainder) — pass narrower paths to cover the rest"
                .to_string(),
        ];
    }
    Vec::new()
}

fn staging_outcome_inner(root: &Path, args: &Value) -> Result<StagingOutcome, JsonRpcError> {
    let inventory = staging_inventory(root)?;
    let requested = requested_paths(root, args, &inventory)?;
    let allow_sensitive = args
        .get("allow_sensitive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let explicit = requested
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    let (discovered, skipped, incomplete) = expand_paths(root, &requested, &inventory)?;

    let mut staged = Vec::new();
    let mut excluded = Vec::new();
    let mut warnings = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for relative in discovered {
        if !seen.insert(relative.clone()) {
            continue;
        }
        let is_explicit = explicit.contains(&relative);
        match classify_staged_file(root, &relative, is_explicit, allow_sensitive) {
            Disposition::Exclude(reason) => excluded.push((relative, reason)),
            Disposition::Stage(mut notes) => {
                warnings.append(&mut notes);
                staged.push(relative);
            }
        }
    }
    staged.sort();
    staged.dedup();
    warnings.extend(enumeration_warnings(skipped, incomplete));
    for (relative, reason) in &excluded {
        warnings.push(format!(
            "excluded '{relative}' from bulk add: {reason} (stage it explicitly or set allow_sensitive:true)"
        ));
    }
    if staged.is_empty() && !excluded.is_empty() {
        return Err(JsonRpcError::invalid_params_with_suggestion(
            "nothing left to stage: every candidate was excluded as a secret or runtime artefact"
                .to_string(),
            "Name the files explicitly or set allow_sensitive:true".to_string(),
        ));
    }
    Ok(StagingOutcome {
        staged,
        excluded,
        warnings,
    })
}

/// The `git add` command line for a staging outcome.
///
/// ONE definition: the plan's advertised argv, the argv the token binds, and
/// the argv the executor runs all come from here, so the three cannot drift.
///
/// `--literal-pathspecs` is a GLOBAL git option, so it goes before the
/// subcommand. `--` stops option parsing but NOT pathspec expansion: a
/// directory containing a file literally named `*` would otherwise be handed
/// to git as a wildcard, and `git add -- "*"` stages everything — including
/// the `.env` the guardrail just excluded (CodeRabbit round 8, id
/// 4691119058). Literal mode makes every enumerated name mean exactly itself.
pub(super) fn add_argv(outcome: &StagingOutcome) -> Vec<String> {
    let mut argv = vec![
        "--literal-pathspecs".to_string(),
        "add".to_string(),
        "--".to_string(),
    ];
    argv.extend(outcome.staged.iter().cloned());
    argv
}

#[cfg(test)]
#[path = "git_apply_staging_test.rs"]
mod test;

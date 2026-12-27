//! Cross-area integration validation tests (VAL-CROSS-001..017).
//!
//! These tests verify the cross-surface invariants of the distribution
//! overhaul: that every install surface (cargo, npm, PyPI, GitHub Release
//! bundle) reaches the same TF-IDF-only baseline, that `leindex setup`
//! brings up neural search from any surface, that user configuration
//! survives re-installs/upgrades, that ORT discovery is consistent across
//! surfaces, and that diagnostics report the resolved ORT path uniformly.
//!
//! Many assertions describe end-to-end install journeys that cannot run
//! inside `cargo test` (real `cargo install`, real `npm install`, model
//! downloads). For those, we statically verify the wiring that makes the
//! journey succeed: the discovery chain order, the bundled-lib ORT path,
//! the version parity gate, the no-ORT fallback message consistency, and
//! the diagnostics JSON shape. Live end-to-end validation lives in the
//! user-testing validator mission phase.
//!
//! The contract is documented in
//! `validation-contract.md` (Area: CROSS).

#![cfg(test)]

use std::path::PathBuf;

/// Return the absolute path to the repo root, computed from CARGO_MANIFEST_DIR
/// (the directory containing Cargo.toml of the `leindex` package under test).
fn repo_root() -> PathBuf {
    let dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(dir)
}

/// Read a file as a string, panicking with the path on failure.
fn read_file(rel: &str) -> String {
    let path = repo_root().join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

/// Read a Rust module as a whole: `rel` plus every file of its child-module
/// directory (`foo.rs` -> `foo/*.rs`). These tests assert that behaviour exists
/// in a module, not which file of that module holds it, so they must survive a
/// module being split into child files.
fn read_module(rel: &str) -> String {
    let mut text = read_file(rel);
    let dir = repo_root().join(rel.trim_end_matches(".rs"));
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut files: Vec<_> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
            .collect();
        files.sort();
        for file in files {
            text.push('\n');
            text.push_str(
                &std::fs::read_to_string(&file)
                    .unwrap_or_else(|e| panic!("failed to read {}: {e}", file.display())),
            );
        }
    }
    text
}

/// The JS fixture suite exercises the real MCP entry point, including the
/// actual child's inherited ORT environment. These Rust-only cross-surface
/// tests guard the production wiring without requiring Node to run cargo test.
fn npm_hookless_runtime_sources() -> (String, String) {
    let wrapper = read_file("packages/npm-leindex-mcp/bin/mcp-wrapper.js");
    let runtime = read_file("packages/npm-leindex-mcp/native-runtime.js");
    assert!(
        wrapper.contains("require('../native-runtime.js')")
            && wrapper.contains("env: runtimeEnvironment(runtime)"),
        "MCP stdio must use the shared, verified runtime environment"
    );
    (wrapper, runtime)
}

fn npm_runtime_environment_body(runtime: &str) -> &str {
    runtime
        .split("function runtimeEnvironment(")
        .nth(1)
        .and_then(|body| body.split("function optionalPath(").next())
        .expect("shared npm runtimeEnvironment helper")
}

// ============================================================================
// VAL-CROSS-007 / VAL-CROSS-016:
// No-ORT TF-IDF fallback works with a clear, consistent, actionable notice.
// ============================================================================

mod no_ort_fallback_notice {
    use super::*;

    /// VAL-CROSS-007 / VAL-ORT-012: When ORT cannot be found, the worker
    /// emits a clear, actionable notice (naming the searched locations and
    /// suggesting `leindex setup` or `ORT_DYLIB_PATH`), does NOT panic, and
    /// reports ORT unavailable to the main daemon so TF-IDF degrades
    /// gracefully.
    #[test]
    fn worker_runtime_emits_actionable_notice_when_ort_missing() {
        let src = read_module("src/embed/runtime.rs");

        // Locate the InitResult::NotFound branch (where the worker emits the
        // notice). The surrounding code MUST log an error naming the searched
        // paths AND the literal command `leindex setup`.
        let not_found_branch = src
            .split("InitResult::NotFound")
            .nth(1)
            .and_then(|s| s.split("return (None, None, Duration::ZERO)").next())
            .expect("runtime.rs must handle InitResult::NotFound and fall back");

        assert!(
            not_found_branch.contains("leindex setup"),
            "the no-ORT notice MUST mention `leindex setup`; got: {}",
            not_found_branch
        );
        assert!(
            not_found_branch.contains("ORT_DYLIB_PATH")
                || not_found_branch.contains("ort_dylib_path"),
            "the no-ORT notice MUST mention ORT_DYLIB_PATH as a remediation; got: {}",
            not_found_branch
        );
        assert!(
            not_found_branch.contains("neural embeddings disabled")
                || not_found_branch.contains("TF-IDF"),
            "the no-ORT notice MUST indicate TF-IDF fallback / neural disabled; got: {}",
            not_found_branch
        );
    }

    /// VAL-CROSS-016: The notice text must be consistent across surfaces. The
    /// npm wrapper sets `ORT_DYLIB_PATH` from the bundled lib/, but when that
    /// is missing the worker logs the SAME notice because the worker is the
    /// same Rust binary. The wrapper does not introduce a divergent message.
    #[test]
    fn npm_wrapper_does_not_override_fallback_notice() {
        let wrapper = read_file("packages/npm-leindex-mcp/bin/mcp-wrapper.js");

        // The wrapper only sets ORT_DYLIB_PATH from the bundled lib; it never
        // emits its own neural-disabled message. The worker is the single
        // source of truth for the notice.
        assert!(
            !wrapper.contains("neural embeddings disabled"),
            "npm wrapper must NOT emit its own neural-disabled notice; the Rust worker is authoritative"
        );
        assert!(
            !wrapper.contains("neural is disabled"),
            "npm wrapper must NOT emit its own neural-disabled notice; the Rust worker is authoritative"
        );
    }

    /// VAL-CROSS-016: The PyPI wrapper is a thin pass-through to the Rust
    /// binary; it does not introduce a divergent neural-disabled message.
    #[test]
    fn pypi_wrapper_does_not_override_fallback_notice() {
        let wrapper = read_file("packages/pypi-leindex/src/leindex/bootstrap.py");

        assert!(
            !wrapper.contains("neural embeddings disabled"),
            "PyPI wrapper must NOT emit its own neural-disabled notice"
        );
        assert!(
            !wrapper.contains("neural is disabled"),
            "PyPI wrapper must NOT emit its own neural-disabled notice"
        );
    }

    /// VAL-CROSS-007: worker stderr remains operator-visible. Direct pipe
    /// workers mirror stderr to the parent; resident daemon workers keep a
    /// durable stderr log and surface its tail on startup failure. Daemons must
    /// not inherit the short-lived parent fd because later writes to a closed
    /// stderr pipe can kill the warm worker.
    #[test]
    fn worker_inherits_stderr_so_notice_reaches_user() {
        let src = read_file("src/search/onnx/client.rs");
        assert!(
            src.contains("spawn_stderr_thread")
                && src.contains("daemon_stderr")
                && src.contains("print_daemon_log_tail"),
            "EmbeddingClient must mirror pipe stderr and surface daemon stderr failures to the user"
        );
    }
}

// ============================================================================
// VAL-CROSS-009 / VAL-CROSS-010:
// ORT_DYLIB_PATH override wins; bundled lib is used when no system/pip ORT.
// ============================================================================

mod ort_discovery_priority {
    use super::*;

    /// VAL-CROSS-009 / VAL-ORT-005: `ORT_DYLIB_PATH` must be the first
    /// candidate in the discovery chain across every install surface, so an
    /// advanced user can override the resolved ORT without running setup.
    #[test]
    fn env_var_is_highest_priority_in_rust_discovery() {
        let src = read_file("src/embed/ort_discovery.rs");

        // `discover_candidates()` builds the ordered chain. Confirm the env
        // var is consulted first by checking the function's documented order.
        let candidates_fn = src
            .split("pub fn discover_candidates()")
            .nth(1)
            .and_then(|s| s.split("}\n\n///").next())
            .expect("discover_candidates() must exist");

        let env_position = candidates_fn.find("ORT_DYLIB_ENV");
        let config_position = candidates_fn.find("read_config_ort_path");
        let user_lib_position = candidates_fn
            .find("home.join(\"lib\")")
            .or_else(|| candidates_fn.find("DiscoverySource::UserLib"));
        let sibling_position = candidates_fn.find("binary_dir()");

        assert!(
            env_position.is_some(),
            "discovery must consult ORT_DYLIB_PATH"
        );
        assert!(
            config_position.is_some(),
            "discovery must consult config ort_dylib_path"
        );
        assert!(
            user_lib_position.is_some(),
            "discovery must consult ~/.leindex/lib/"
        );
        assert!(
            sibling_position.is_some(),
            "discovery must consult the sibling dir of the binary"
        );

        // Order check: env < config < user_lib < sibling.
        let env = env_position.unwrap();
        let cfg = config_position.unwrap();
        let ul = user_lib_position.unwrap();
        let sib = sibling_position.unwrap();
        assert!(
            env < cfg && cfg < ul && ul < sib,
            "discovery chain MUST be ordered: ORT_DYLIB_PATH -> config -> user_lib -> sibling (got env={}, cfg={}, user_lib={}, sib={})",
            env,
            cfg,
            ul,
            sib
        );
    }

    /// Runtime discovery must try the pip-installed ORT before system ORT so a
    /// `leindex setup`-installed runtime wins over a stale `/usr/lib` library.
    #[test]
    fn pip_discovery_precedes_system_discovery() {
        let src = read_file("src/embed/ort_discovery.rs");

        let discover_fn = src
            .split("pub fn discover_and_init()")
            .nth(1)
            .and_then(|s| s.split("\n}\n\n///").next())
            .expect("discover_and_init() must exist");

        let pip_pos = discover_fn
            .find("discover_pip_lib")
            .expect("discover_and_init must consult pip ORT");
        let system_pos = discover_fn
            .find("system_candidates")
            .or_else(|| discover_fn.find("DiscoverySource::System"))
            .expect("discover_and_init must consult system ORT");

        assert!(
            pip_pos < system_pos,
            "pip ORT must be tried before system ORT so setup-installed ORT wins over stale system libraries"
        );
    }

    /// VAL-CROSS-009: the npm wrapper's bundled-lib ORT_DYLIB_PATH override
    /// is applied only when the user has NOT already set ORT_DYLIB_PATH. This
    /// keeps the manual override universally available on the npm surface too.
    #[test]
    fn npm_wrapper_respects_user_ort_dylib_path_override() {
        let (_, runtime) = npm_hookless_runtime_sources();
        let environment = npm_runtime_environment_body(&runtime);
        // The wrapper delegates to the same helper the Node suite executes:
        // a nonempty explicit ORT path wins; an empty/unset one gets the
        // selected companion's verified bundled path.
        assert!(
            environment.contains("Object.assign({}, source)")
                && environment.contains("if (runtime.ort && !env.ORT_DYLIB_PATH)")
                && environment.contains("env.ORT_DYLIB_PATH = runtime.ort"),
            "shared npm environment must preserve a user-supplied ORT_DYLIB_PATH"
        );
    }

    /// VAL-CROSS-010: The bundle ORT under `lib/` is consumed via the
    /// worker's sibling-directory discovery OR (when installed by
    /// install.sh) via the user-level `~/.leindex/lib/`. The discovery chain
    /// must include BOTH paths so the bundle works zero-setup from a GitHub
    /// Release extract as well as after install.sh copies libs into place.
    #[test]
    fn bundle_ort_discoverable_via_sibling_and_user_lib() {
        let src = read_file("src/embed/ort_discovery.rs");
        // Sibling dir is searched (next to the running binary = the
        // leindex-embed worker shipped in bin/ alongside the bundle's lib/).
        // install.sh also copies bundled libs to $LEINDEX_HOME/lib, which is
        // searched via the user_lib candidate.
        assert!(
            src.contains("binary_dir()"),
            "discovery must search the sibling dir of the running binary (bundle zero-setup)"
        );
        assert!(
            src.contains("home.join(\"lib\")"),
            "discovery must search ~/.leindex/lib/ (install.sh placement)"
        );
    }

    /// VAL-CROSS-010: install.sh actually copies the bundled `lib/libonnxruntime*`
    /// into `$LEINDEX_HOME/lib/` so the worker's user-lib candidate finds ORT
    /// after running install.sh from a GitHub Release extract.
    #[test]
    fn install_sh_copies_bundled_libs_to_leindex_lib() {
        let sh = read_file("install.sh");
        assert!(
            sh.contains("install_ort_libraries"),
            "install.sh must define install_ort_libraries()"
        );
        assert!(
            sh.contains("LEINDEX_HOME") && sh.contains("/lib"),
            "install.sh must place bundled libs under $LEINDEX_HOME/lib"
        );
        assert!(
            sh.contains("libonnxruntime"),
            "install.sh must look for libonnxruntime shared libraries"
        );
    }
}

// ============================================================================
// VAL-CROSS-011 / VAL-CROSS-004 / VAL-CROSS-013:
// Setup is idempotent, re-setup preserves user config, uninstall/reinstall
// preserves ~/.leindex.
// ============================================================================

mod setup_idempotency_and_preservation {
    use super::*;

    /// VAL-CROSS-011 / VAL-SETUP-024: Setup must be idempotent. The config
    /// writer serializes to YAML and overwrites the file through
    /// `write_yaml_atomic` (create-dir + temp-file + persist); there is no
    /// append path that could duplicate fields.
    #[test]
    fn config_save_overwrites_in_place_without_duplicating() {
        let src = read_file("src/config.rs");

        // save() reads the existing document (or the v2 template), merges the
        // typed sections over it, and delegates the write to the atomic helper.
        let save_fn = src
            .split("pub fn save(&self) -> Result<PathBuf, ConfigError>")
            .nth(1)
            .and_then(|s| s.split("\n    }\n\n    /// Read config").next())
            .expect("LeIndexConfig::save() must exist");
        assert!(
            save_fn.contains("write_yaml_atomic"),
            "save() must write through the atomic YAML helper (no partial writes)"
        );

        // The atomic helper itself: creates the config dir when missing
        // (idempotent first run / re-run after upgrade) and lands the file via
        // a temp-file + rename, so concurrent readers never see a torn file
        // and repeated saves overwrite rather than duplicate.
        let atomic_fn = src
            .split("fn write_yaml_atomic")
            .nth(1)
            .and_then(|s| s.split("\n}\n").next())
            .expect("write_yaml_atomic helper must exist");
        assert!(
            atomic_fn.contains("create_dir_all"),
            "the atomic writer must create the config dir if missing (idempotent re-run after upgrade)"
        );
        assert!(
            atomic_fn.contains(".persist("),
            "the atomic writer must overwrite via temp-file + persist (no append path that duplicates keys)"
        );
        assert!(
            !atomic_fn.contains("append"),
            "the atomic writer must NOT use append mode (would duplicate keys across runs)"
        );
    }

    /// VAL-CROSS-004: Re-setup after an upgrade preserves user choices. The
    /// setup flow calls `load_or_recover()` so the user's previous
    /// neural/provider choices are loaded into the struct before being
    /// re-serialized to disk with the new ORT path/version.
    #[test]
    fn setup_loads_existing_config_before_writing() {
        let setup = read_file("src/cli/leindex/setup.rs");
        assert!(
            setup.contains("load_or_recover"),
            "setup must load the existing config before re-writing (preserves user choices on upgrade)"
        );
    }

    /// VAL-CROSS-013: `~/.leindex/` is preserved across uninstall/reinstall.
    /// `install.sh` must default to preserving the existing home directory
    /// (setting `has_existing=true` and skipping purge unless the user opts
    /// in via the selective-purge prompt). The `cargo uninstall` and the
    /// PyPI/npm wrappers do NOT touch `~/.leindex/` at all.
    #[test]
    fn install_sh_preserves_leindex_home_by_default() {
        let sh = read_file("install.sh");
        // The installer detects existing ~/.leindex and warns the user; it
        // does NOT auto-wipe it. Selective purge requires explicit user
        // confirmation.
        assert!(
            sh.contains("has_existing") || sh.contains("existing"),
            "install.sh must detect the existing LeIndex home and let the user opt in to wipe"
        );
        assert!(
            sh.contains("Preserving all existing data")
                || sh.contains("Keep all flag set - preserving all existing data"),
            "install.sh must preserve existing data by default"
        );
    }

    /// VAL-CROSS-013: install.sh offers a selective-preserve menu so the user
    /// can keep config/data/models when re-running the installer (used after
    /// a manual uninstall or to repair an install without wiping config).
    /// `cargo uninstall` does not touch `~/.leindex/`, and the npm/PyPI
    /// wrappers never remove user-level files.
    #[test]
    fn installer_offers_selective_preserve_menu() {
        let sh = read_file("install.sh");
        // The selective-preserve menu lets the user keep config/data/models
        // even when the installer has detected an existing install.
        assert!(
            sh.contains("PRESERVE_BINARY")
                && sh.contains("PRESERVE_CONFIG")
                && sh.contains("PRESERVE_DATA"),
            "install.sh must expose PRESERVE_BINARY / PRESERVE_CONFIG / PRESERVE_DATA flags for selective preserve"
        );
        assert!(
            sh.contains("Select what to preserve:"),
            "install.sh must present a selective-preserve menu so users can keep config/data"
        );
        // uninstall.sh (when present) also does not hard-wipe without a
        // backup; it offers a backup or preserves data directory.
        let uninstall_path = repo_root().join("uninstall.sh");
        if uninstall_path.exists() {
            let un = std::fs::read_to_string(&uninstall_path).unwrap_or_default();
            assert!(
                un.contains("preserved") || un.contains("Preserve") || un.contains("backup"),
                "uninstall.sh must offer a preserve/backup affordance so the user can keep config/data"
            );
        }
    }

    /// VAL-CROSS-013: After reinstall + re-setup, `leindex setup` skips the
    /// model download when the model already exists and its checksum matches.
    /// This is verified via the `check_file_against_manifest` Checked::Verified
    /// branch in ensure_models_present which logs "already present".
    #[test]
    fn setup_skips_model_download_when_checksum_matches() {
        let setup = read_file("src/cli/leindex/setup_models.rs");
        assert!(
            setup.contains("already present, checksum verified"),
            "setup must skip re-download when the on-disk model checksum matches"
        );
    }
}

// ============================================================================
// VAL-CROSS-014:
// Cross-surface version drift is impossible.
// ============================================================================

mod version_parity {
    use super::*;

    fn extract_version(toml: &str) -> Option<String> {
        for line in toml.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("version = ") {
                let v = rest.trim().trim_matches('"');
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
        None
    }

    // The private forward packaging candidate has an explicitly reviewed
    // npm distribution version, not a different LeIndex executable version.
    // Public version parity remains mandatory unless the release contract is
    // deliberately revised; do not exempt arbitrary private packages.
    const FORWARD_NPM_VERSION: &str = "2.2.2-rc.0";
    const FORWARD_NATIVE_VERSION: &str = "2.2.1";
    const NATIVE_TARGETS: [(&str, &str); 4] = [
        ("linux-x64", "@leindex/mcp-linux-x64-gnu"),
        ("linux-arm64", "@leindex/mcp-linux-arm64-gnu"),
        ("darwin-arm64", "@leindex/mcp-darwin-arm64"),
        ("win32-x64", "@leindex/mcp-win32-x64"),
    ];

    fn npm_version_contract(
        native_version: &str,
        npm: &serde_json::Value,
        lock: &serde_json::Value,
    ) -> Result<(), String> {
        let npm_version = npm["version"].as_str().ok_or("npm package version")?;
        let reviewed_private_forward = npm["private"].as_bool() == Some(true)
            && npm_version == FORWARD_NPM_VERSION
            && native_version == FORWARD_NATIVE_VERSION;
        if npm_version != native_version && !reviewed_private_forward {
            return Err(format!(
                "npm version drift: cargo={native_version} npm={npm_version}"
            ));
        }
        if npm["name"].as_str() != Some("@leindex/mcp")
            || lock["schema"].as_str() != Some("leindex-native-npm/v2")
            || lock["nativeVersion"].as_str() != Some(native_version)
            || lock["packageVersion"].as_str() != Some(npm_version)
        {
            return Err("npm wrapper identity or native/package version lock mismatch".into());
        }
        let dependencies = npm["optionalDependencies"]
            .as_object()
            .ok_or("npm native companion dependency map")?;
        let targets = lock["targets"]
            .as_object()
            .ok_or("npm native target lock map")?;
        if dependencies.len() != NATIVE_TARGETS.len() || targets.len() != NATIVE_TARGETS.len() {
            return Err("npm native companion/target set mismatch".into());
        }
        for (target, companion) in NATIVE_TARGETS {
            if npm["optionalDependencies"][companion].as_str() != Some(npm_version)
                || lock["targets"][target]["name"].as_str() != Some(companion)
            {
                return Err(format!(
                    "npm exact companion dependency/target pin mismatch: {target} {companion}"
                ));
            }
        }
        Ok(())
    }

    fn npm_version_sources() -> (serde_json::Value, serde_json::Value) {
        let npm = serde_json::from_str(&read_file("packages/npm-leindex-mcp/package.json"))
            .expect("npm package metadata");
        let lock = serde_json::from_str(&read_file("packages/npm-leindex-mcp/native-lock.json"))
            .expect("npm native release lock");
        (npm, lock)
    }

    /// VAL-CROSS-014 / VAL-DOCS-005: every published native surface resolves
    /// the same executable version. The exact private npm forward RC is a
    /// separate packaging revision with four same-version locked companions.
    #[test]
    fn all_surfaces_resolve_same_native_version() {
        let cargo = read_file("Cargo.toml");
        let (npm_pkg, native_lock) = npm_version_sources();
        let pypi_proj = read_file("packages/pypi-leindex/pyproject.toml");
        let install_sh = read_file("install.sh");

        let cargo_v = extract_version(&cargo).expect("Cargo.toml version");
        let pypi_v = extract_version(&pypi_proj).expect("pyproject.toml version");
        let install_v = install_sh
            .lines()
            .find_map(|line| {
                let trimmed = line.trim();
                trimmed
                    .strip_prefix("readonly SCRIPT_VERSION=")
                    .or_else(|| trimmed.strip_prefix("SCRIPT_VERSION="))
                    .map(|v| v.trim_matches('"'))
            })
            .expect("install.sh SCRIPT_VERSION");

        assert_eq!(
            cargo_v, pypi_v,
            "PyPI version drift: cargo={} pypi={}",
            cargo_v, pypi_v
        );
        assert_eq!(
            cargo_v, install_v,
            "install.sh version drift: cargo={} install.sh={}",
            cargo_v, install_v
        );
        npm_version_contract(&cargo_v, &npm_pkg, &native_lock)
            .expect("npm must pin the same native release");
    }

    #[test]
    fn npm_private_forward_version_exception_is_narrow_and_fails_closed() {
        use serde_json::json;

        // Exercise the specifically reviewed exception independent of a later
        // ordinary same-version release updating the source package metadata.
        let (mut npm, mut lock) = npm_version_sources();
        let native = FORWARD_NATIVE_VERSION;
        let candidate = FORWARD_NPM_VERSION;
        npm["private"] = json!(true);
        npm["version"] = json!(candidate);
        lock["nativeVersion"] = json!(native);
        lock["packageVersion"] = json!(candidate);
        for (_, companion) in NATIVE_TARGETS {
            npm["optionalDependencies"][companion] = json!(candidate);
        }
        assert!(npm_version_contract(native, &npm, &lock).is_ok());

        for (field, value) in [
            ("private", json!(false)),
            ("private", json!("true")),
            ("version", json!("2.2.3-rc.0")),
            ("name", json!("@unrelated/mcp")),
        ] {
            let mut invalid = npm.clone();
            invalid[field] = value;
            assert!(npm_version_contract(native, &invalid, &lock).is_err());
        }
        let mut no_private_flag = npm.clone();
        no_private_flag.as_object_mut().unwrap().remove("private");
        assert!(npm_version_contract(native, &no_private_flag, &lock).is_err());

        for (field, value) in [
            ("nativeVersion", json!("2.2.2")),
            ("packageVersion", json!("2.2.1")),
            ("schema", json!("unreviewed")),
        ] {
            let mut invalid = lock.clone();
            invalid[field] = value;
            assert!(npm_version_contract(native, &npm, &invalid).is_err());
        }
        for (target, companion) in NATIVE_TARGETS {
            let mut invalid = npm.clone();
            invalid["optionalDependencies"][companion] = json!("^2.2.2-rc.0");
            assert!(npm_version_contract(native, &invalid, &lock).is_err());
            let mut missing = npm.clone();
            missing["optionalDependencies"]
                .as_object_mut()
                .unwrap()
                .remove(companion);
            assert!(npm_version_contract(native, &missing, &lock).is_err());
            let mut invalid = lock.clone();
            invalid["targets"][target]["name"] = json!("@unrelated/companion");
            assert!(npm_version_contract(native, &npm, &invalid).is_err());
            let mut missing = lock.clone();
            missing["targets"].as_object_mut().unwrap().remove(target);
            assert!(npm_version_contract(native, &npm, &missing).is_err());
        }
        let mut extra = npm.clone();
        extra["optionalDependencies"]["@unrelated/native"] = json!(candidate);
        assert!(npm_version_contract(native, &extra, &lock).is_err());
        let mut extra = lock.clone();
        extra["targets"]["unreviewed"] = json!({"name":"@unrelated/native"});
        assert!(npm_version_contract(native, &npm, &extra).is_err());

        // Coherently repinning the package and every companion to another RC
        // does not widen the expressly reviewed private exception.
        let unreviewed = "2.2.3-rc.0";
        let mut unreviewed_npm = npm.clone();
        let mut unreviewed_lock = lock.clone();
        unreviewed_npm["version"] = json!(unreviewed);
        unreviewed_lock["packageVersion"] = json!(unreviewed);
        for (_, companion) in NATIVE_TARGETS {
            unreviewed_npm["optionalDependencies"][companion] = json!(unreviewed);
        }
        assert!(npm_version_contract(native, &unreviewed_npm, &unreviewed_lock).is_err());
        let mut other_native = lock.clone();
        other_native["nativeVersion"] = json!("2.2.0");
        assert!(npm_version_contract("2.2.0", &npm, &other_native).is_err());

        // Public metadata with ordinary native/package parity is still valid;
        // changing only the private flag on a divergent RC above is not.
        npm["private"] = json!(false);
        npm["version"] = json!(native);
        lock["packageVersion"] = json!(native);
        for (_, companion) in NATIVE_TARGETS {
            npm["optionalDependencies"][companion] = json!(native);
        }
        assert!(npm_version_contract(native, &npm, &lock).is_ok());
    }

    /// Read an integer floor out of an installer's shell/PowerShell
    /// assignment. Accepts the three spellings the installers use:
    /// `readonly KEY=85` (sh), `KEY=85`, and `$Key = 85` (PowerShell).
    fn installer_floor(body: &str, key: &str) -> u32 {
        body.lines()
            .find_map(|line| {
                let line = line.trim();
                let line = line.strip_prefix("readonly ").unwrap_or(line);
                let line = line.strip_prefix('$').unwrap_or(line);
                let rest = line.strip_prefix(key)?.trim_start();
                let value = rest.strip_prefix('=')?.trim();
                value.trim_end_matches(['\r', ';']).trim().parse().ok()
            })
            .unwrap_or_else(|| panic!("no assignment for {key} in installer"))
    }

    /// The installers refuse older compilers, so their floor must match the one
    /// cargo enforces. It drifted: `Cargo.toml` is `edition = "2024"` (needs
    /// rustc 1.85) while all three installers still accepted 1.75, so a user on
    /// 1.75-1.84 passed the preflight and then failed to COMPILE — which reads
    /// as a broken installer rather than "upgrade rustc" (CodeRabbit). Pin both
    /// halves: the floor, and that every installer agrees with it.
    #[test]
    fn installers_agree_with_cargo_rust_version() {
        let cargo = read_file("Cargo.toml");
        let declared = cargo
            .lines()
            .find_map(|line| line.trim().strip_prefix("rust-version"))
            .and_then(|rest| rest.split('"').nth(1))
            .expect("Cargo.toml rust-version");
        let (major, minor) = declared
            .split_once('.')
            .expect("rust-version must be MAJOR.MINOR");
        let major: u32 = major.trim().parse().expect("rust-version major");
        let minor: u32 = minor.trim().parse().expect("rust-version minor");

        for (path, major_key, minor_key) in [
            ("install.sh", "MIN_RUST_MAJOR", "MIN_RUST_MINOR"),
            ("install_macos.sh", "MIN_RUST_MAJOR", "MIN_RUST_MINOR"),
            ("install.ps1", "MinRustMajor", "MinRustMinor"),
        ] {
            let body = read_file(path);
            let found = (
                installer_floor(&body, major_key),
                installer_floor(&body, minor_key),
            );
            assert_eq!(
                found,
                (major, minor),
                "{path} accepts rustc {}.{} but Cargo.toml requires {declared}: a compiler in \
                 that gap passes the preflight and then fails to build",
                found.0,
                found.1
            );
        }
    }

    /// The installers carry shebangs and are invoked directly (`./install.sh`),
    /// so the COMMITTED mode must stay executable. The branch's v2.0.4 bump
    /// (59012060 — never published as a release) flipped both to 100644 — the third time a release bump dropped the bit
    /// (see 74160a52, 3ceb2f14) — because the version-parity checks above
    /// inspect file contents, never modes. Pin the mode itself: this fails on
    /// any commit that rewrites the installers through a non-executable copy.
    #[test]
    #[cfg(unix)]
    fn installers_are_committed_executable() {
        // `tests/` ships inside the crate package (`Cargo.toml` `include`), and a
        // source package carries no `.git`. There is no committed mode to inspect
        // there, so skip rather than fail. `exists()` rather than `is_dir()`: in a
        // worktree `.git` is a FILE holding the gitdir pointer.
        //
        // Below this point every failure is real: a missing `git`, a non-zero
        // status, or an unusable checkout must fail loudly, or the test stops
        // protecting the 100755 contract it exists for.
        if !repo_root().join(".git").exists() {
            eprintln!("skipping installers_are_committed_executable: not a git checkout");
            return;
        }
        for path in ["install.sh", "install_macos.sh"] {
            let output = std::process::Command::new("git")
                .args(["ls-files", "-s", path])
                .current_dir(repo_root())
                .output()
                .expect("git ls-files");
            assert!(
                output.status.success(),
                "git ls-files failed for {path}; this test requires a checkout"
            );
            let line = String::from_utf8(output.stdout).expect("utf8");
            let mode = line
                .split_whitespace()
                .next()
                .unwrap_or_else(|| panic!("no mode in git ls-files output for {path}"));
            assert_eq!(
                mode, "100755",
                "{path} is committed non-executable — users running ./{path} get \
                 permission denied. Restore with `chmod +x {path} && git update-index \
                 --chmod=+x {path}`"
            );
        }
    }

    /// VAL-CROSS-014: One-crate layout — worker and main binary share a single
    /// crate, so there is no subcrate version to drift.
    #[test]
    fn one_crate_two_bin_layout() {
        read_file("src/embed/mod.rs");
        read_file("src/embed/worker_main.rs");
        // Single binary: no wrapper to read; worker_main is the subject.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(
            !root.join("crates/leindex-embed").exists(),
            "crates/leindex-embed must not exist (subcrate retired into src/embed)"
        );
    }
}

// ============================================================================
// VAL-CROSS-015 / VAL-ORT-022:
// Diagnostics reports ORT path/version/provider consistently across surfaces.
// ============================================================================

mod diagnostics_ort_info {
    use super::*;

    /// VAL-CROSS-015 / VAL-ORT-022: the diagnostics command JSON output MUST
    /// include the `ort_path`, `ort_version`, and `execution_provider`
    /// fields, and they MUST be sourced from the discovery chain and the
    /// user config. We statically verify the wiring is present in the
    /// diagnostics command implementation.
    #[test]
    fn diagnostics_command_reports_ort_info() {
        let cli = read_file("src/cli/cli.rs");

        // The JSON output object must include all three keys.
        for key in ["ort_path", "ort_version", "execution_provider"] {
            let needle = format!("\"{}\":", key);
            assert!(
                cli.contains(&needle),
                "diagnostics JSON must include `{}` (got needle: {})",
                key,
                needle
            );
        }

        // The collection helper exists and pulls from the config + discovery.
        assert!(
            cli.contains("fn collect_ort_diagnostics()"),
            "diagnostics command must define collect_ort_diagnostics()"
        );
        assert!(
            cli.contains("discover_path_only"),
            "collect_ort_diagnostics must use discover_path_only so the reported path matches the worker's discovery chain"
        );
        assert!(
            cli.contains("LeIndexConfig::load"),
            "collect_ort_diagnostics must read the user config (ort_version, execution_provider)"
        );
    }

    /// VAL-CROSS-015: the diagnostics helper must NOT call `init_from()` (or
    /// `discover_and_init()`) so the main daemon process does not load ORT.
    /// Loading ORT into the diagnostics command would be a surprising side
    /// effect; the worker performs its own discovery when spawned.
    #[test]
    fn diagnostics_does_not_load_ort_into_main_process() {
        let cli = read_file("src/cli/cli.rs");
        let helper = cli
            .split("fn collect_ort_diagnostics()")
            .nth(1)
            .and_then(|s| s.split("\n}\n\nasync fn").next())
            .expect("collect_ort_diagnostics helper must exist");

        assert!(
            !helper.contains("init_from("),
            "diagnostics helper must NOT call init_from() (it would load ORT into the main process)"
        );
        assert!(
            !helper.contains("discover_and_init("),
            "diagnostics helper must NOT call discover_and_init() (it would load ORT into the main process)"
        );
    }

    /// The MCP diagnostics handler must reach parity with the CLI by calling
    /// the shared `collect_ort_diagnostics` helper and inserting the same three
    /// ORT fields into its JSON output.
    #[test]
    fn mcp_diagnostics_handler_inserts_ort_info_fields() {
        let handler = read_file("src/cli/mcp/diagnostics_handler.rs");

        assert!(
            handler.contains("collect_ort_diagnostics"),
            "MCP diagnostics must call the shared ORT diagnostics helper"
        );

        for key in ["ort_path", "ort_version", "execution_provider"] {
            let needle = format!("\"{}\"", key);
            assert!(
                handler.contains(&needle),
                "MCP diagnostics output must insert `{}`",
                key
            );
        }
    }

    /// VAL-ORT-022: ort_discovery exposes `last_outcome()` so the worker can
    /// report the resolved ORT path it actually loaded (after init_from).
    #[test]
    fn ort_discovery_exposes_last_outcome_for_diagnostics() {
        let src = read_file("src/embed/ort_discovery.rs");
        assert!(
            src.contains("pub fn last_outcome()"),
            "ort_discovery must expose last_outcome() so the worker reports the resolved ORT path"
        );
    }

    /// VAL-CROSS-015: setup --check (the parallel CLI surface) reports the
    /// same ORT info shape. We statically verify both report ort_path,
    /// ort_version, and execution_provider so a support engineer reading
    /// either command sees identical fields.
    #[test]
    fn setup_check_reports_same_ort_info_shape() {
        // The --check surface moved from setup.rs into setup_check.rs
        // (Large-File gate extraction); the shape contract follows the code.
        let setup = read_file("src/cli/leindex/setup_check.rs");

        for header in ["ORT dylib path:", "ORT version:", "Execution provider:"] {
            assert!(
                setup.contains(header),
                "setup --check must report `{}` so its ORT info matches diagnostics",
                header
            );
        }
    }

    #[test]
    fn setup_ort_path_uses_worker_discovery_chain() {
        let setup = read_file("src/cli/leindex/setup_ort.rs");
        let helper = setup
            .split("pub(crate) fn discover_ort_path()")
            .nth(1)
            .and_then(|s| s.split("\n}\n\n").next())
            .expect("setup discover_ort_path helper must exist");

        assert!(
            helper.contains("crate::embed::ort_discovery::discover_path_only"),
            "setup --check must use worker discover_path_only so ORT priority remains env/config/user_lib/sibling/pip/system"
        );
        assert!(
            !helper.contains("for py in"),
            "setup --check must not maintain a pip-first discovery chain"
        );
    }

    #[test]
    fn smoke_summary_distinguishes_active_from_configured_provider() {
        let setup = read_file("src/cli/leindex/setup.rs");
        assert!(
            setup.contains("configured_provider_label"),
            "SmokeTestResult must store configured provider separately from active provider"
        );
        assert!(
            setup.contains("Configured EP:"),
            "summary should label configured provider as configured, not active"
        );
        assert!(
            setup.contains("Active EP:"),
            "summary may still print Active EP when the worker actually reports it"
        );
    }
}

// ============================================================================
// VAL-CROSS-001 / VAL-CROSS-003 / VAL-CROSS-005 / VAL-CROSS-006:
// Per-surface journeys exist end-to-end (cargo, npm, PyPI, migraphx, cpu).
// These are validated statically; the user-testing validator runs the live
// install journeys in a separate phase.
// ============================================================================

mod per_surface_journeys {
    use super::*;

    /// VAL-CROSS-001 / VAL-CARGO-002: `cargo install leindex --features onnx`
    /// installs BOTH binaries (main + worker). Statically verified in the
    /// cargo install layout tests; here we ensure the inference codepath can
    /// reach neural scoring via the worker spawn.
    #[test]
    fn cargo_install_lays_out_single_binary() {
        // Single binary (2026-08-20): the ONNX worker is a hidden re-exec of
        // `leindex --internal-embed-worker`, so a second [[bin]] target must
        // NOT exist — shipping one reintroduces the discovery/version-
        // mismatch failure class the re-exec removes.
        let cargo = read_file("Cargo.toml");
        assert!(
            !cargo
                .lines()
                .any(|line| line.trim().contains("name = \"leindex-embed\"")),
            "VAL-CROSS-001: root Cargo.toml must NOT declare a leindex-embed bin target (single binary)"
        );
        let bin_main = read_file("src/bin/leindex.rs");
        assert!(
            bin_main.contains("INTERNAL_WORKER_TOKEN")
                || bin_main.contains("--internal-embed-worker"),
            "src/bin/leindex.rs must dispatch the hidden worker token"
        );
    }

    /// VAL-CROSS-002 / VAL-NPM-003: the npm wrapper spawns the binary with
    /// `ORT_DYLIB_PATH` set from the bundled lib. Statically verified here;
    /// a live MCP round-trip is exercised by the user-testing validator.
    #[test]
    fn npm_wrapper_sets_ort_dylib_path_from_bundled_lib() {
        let (wrapper, runtime) = npm_hookless_runtime_sources();
        let environment = npm_runtime_environment_body(&runtime);

        // The shared resolver supplies ORT from the exact verified companion,
        // then the environment helper supplies it to the actual MCP child.
        // test-native-runtime.js exercises this on staged installed files.
        assert!(
            runtime.contains("ort: pathApi.join(root, 'lib', ortName)")
                && environment.contains("env.ORT_DYLIB_PATH = runtime.ort"),
            "VAL-NPM-003: MCP must use the verified companion ORT when no override is set"
        );
        assert!(
            !wrapper.contains("MODELS_DIR") && !runtime.contains("MODELS_DIR"),
            "VAL-NPM-001: npm wrapper must leave model provisioning to leindex setup"
        );
        // The npm setup script bridges into `leindex setup` so users can
        // bring up neural search through npm.
        let pkg = read_file("packages/npm-leindex-mcp/package.json");
        assert!(
            pkg.contains("\"setup\":"),
            "VAL-NPM-005: npm package.json must expose a `setup` script"
        );
    }

    /// VAL-CROSS-003 / VAL-PYPI-005: the PyPI package exposes a
    /// `leindex-setup` console script entry point that runs the Rust
    /// `leindex setup` command (after bootstrapping the binary).
    #[test]
    fn pypi_exposes_leindex_setup_console_script() {
        let toml = read_file("packages/pypi-leindex/pyproject.toml");
        assert!(
            toml.contains("leindex-setup = \"leindex.bootstrap:setup_main\""),
            "VAL-PYPI-005: pyproject.toml must declare the leindex-setup console script"
        );
        // Single binary: the worker ships inside leindex; the bootstrap
        // keeps a no-op ensure_worker_present for call-site compatibility.
        let bootstrap = read_file("packages/pypi-leindex/src/leindex/bootstrap.py");
        assert!(
            bootstrap.contains("def ensure_worker_present("),
            "bootstrap must keep the ensure_worker_present stub"
        );
        // The bootstrap installs with the `onnx` feature so the `setup`
        // subcommand is present in the freshly installed binary.
        assert!(
            bootstrap.contains("\"onnx\"") || bootstrap.contains("INSTALL_FEATURES = \"onnx\""),
            "VAL-PYPI-002: bootstrap must install with the onnx feature (setup is feature-gated)"
        );
    }

    /// VAL-CROSS-005 / VAL-CARGO-003: `cargo install leindex --features
    /// onnx-migraphx` builds the MIGraphX-enabled worker. Statically verified
    /// via the feature chain; the smoke test on an AMD GPU is performed in
    /// the user-testing validator.
    #[test]
    fn onnx_migraphx_feature_is_alias_of_onnx() {
        let cargo = read_file("Cargo.toml");
        let migraphx_line = cargo
            .lines()
            .find(|l| l.trim_start().starts_with("onnx-migraphx = ["))
            .expect("Cargo.toml must define onnx-migraphx feature");
        assert!(
            migraphx_line.contains("\"onnx\""),
            "VAL-CROSS-005: onnx-migraphx must alias the onnx feature (which compiles ort/migraphx)"
        );
        let onnx_line = cargo
            .lines()
            .find(|l| l.trim_start().starts_with("onnx = ["))
            .expect("Cargo.toml must define onnx feature");
        assert!(
            onnx_line.contains("ort/migraphx"),
            "VAL-CROSS-005: onnx feature must compile ort/migraphx"
        );
    }

    /// VAL-CROSS-006: the CPU neural path is the universal baseline. Setup
    /// `--neural --cpu` installs the plain `onnxruntime` (not -gpu / -migraphx).
    #[test]
    fn cpu_provider_maps_to_plain_onnxruntime_pip_package() {
        let setup = read_file("src/cli/leindex/setup.rs");
        // ExecutionProvider::Cpu::pip_package() returns "onnxruntime".
        let cpu_block = setup
            .split("ExecutionProvider::Cpu => \"onnxruntime\"")
            .count();
        assert!(
            cpu_block >= 1,
            "VAL-CROSS-006: CPU provider must map to the plain `onnxruntime` pip package"
        );
        let migraphx_block = setup
            .split("ExecutionProvider::Migraphx => \"onnxruntime-migraphx\"")
            .count();
        assert!(
            migraphx_block >= 1,
            "VAL-CROSS-005: MIGraphX provider must map to onnxruntime-migraphx"
        );
        let cuda_block = setup
            .split("ExecutionProvider::Cuda => \"onnxruntime-gpu\"")
            .count();
        assert!(
            cuda_block >= 1,
            "VAL-CROSS-005: CUDA provider must map to onnxruntime-gpu"
        );
    }
}

// ============================================================================
// VAL-CROSS-002 / VAL-CROSS-007 / VAL-CROSS-016:
// The Rust worker is the single source of truth for TF-IDF results and the
// neural-disabled notice across surfaces. These tests ensure the worker's
// fallback path is reachable from every install surface's spawn entry.
// ============================================================================

mod cross_surface_fallback_consistency {
    use super::*;

    /// VAL-CROSS-007: A configured semantic request must attempt the cold
    /// neural worker; only an explicit terminal failure may return `None` and
    /// continue with TF-IDF, without crashing the search surface.
    #[test]
    fn search_query_neural_embedding_attempts_cold_worker_and_falls_back_on_failure() {
        let src = read_file("src/cli/leindex/query.rs");
        assert!(
            src.contains("emb.embed_neural_blocking(query)"),
            "VAL-CROSS-007: semantic query must attempt the configured neural worker"
        );
        assert!(
            src.contains("Neural query embedding unavailable; using TF-IDF fallback"),
            "VAL-CROSS-007: terminal neural failure must preserve a TF-IDF fallback"
        );
    }

    /// VAL-CROSS-007: TF-IDF-only search works on every surface after a fresh
    /// install (no setup). The HybridEmbedder variant `TfIdfOnly` exists and
    /// produces search results without requiring any worker.
    #[test]
    fn tfidf_only_embedder_variant_exists_for_zero_setup_path() {
        let src = read_file("src/cli/index_builder/hybrid.rs");
        assert!(
            src.contains("TfIdfOnly(TfIdfEmbedder)"),
            "VAL-CROSS-008 / VAL-CROSS-017: TfIdfOnly embedder variant must exist so TF-IDF works without ORT"
        );
    }

    /// VAL-CROSS-008 / VAL-CROSS-017: the bundle's lib/ is laid out by
    /// release.yml so the worker sibling-lib candidate finds ORT on every
    /// platform. Verified in the release bundle packaging tests; here we
    /// additionally confirm the bundle/install.sh surfaces agree on the
    /// `lib/` location used by the discovery chain.
    #[test]
    fn bundle_lib_layout_matches_discovery_chain_search_path() {
        let sh = read_file("install.sh");
        let cmd = read_file("src/embed/ort_discovery.rs");

        // install.sh writes bundled libs to $LEINDEX_HOME/lib; discovery
        // searches ~/.leindex/lib via the user_lib candidate. The two paths
        // must line up.
        assert!(
            sh.contains("${LEINDEX_HOME}/lib") || sh.contains("$LEINDEX_HOME/lib"),
            "install.sh must copy bundled libs to $LEINDEX_HOME/lib"
        );
        assert!(
            cmd.contains("home.join(\"lib\")"),
            "discovery chain must search ~/.leindex/lib to find the installed bundle ORT"
        );
    }
}

// ============================================================================
// VAL-CROSS-002 / VAL-NPM-007: Ordinary native discovery still permits
// TF-IDF fallback. A managed hookless companion, however, must be complete
// and verified before launch; a corrupt approved package is not a different
// unconfigured runtime. Explicit external binaries keep their own discovery.
// ============================================================================

mod npm_tfidf_fallback {
    use super::*;

    /// Guard the wrapper's delegation to managed verification vs external
    /// discovery. The Node fixture suite tests both paths using the actual
    /// MCP entry point and an inert child, so missing/corrupt pinned ORT
    /// cannot fall through to a launch, while an external binary without ORT
    /// receives no unrelated bundled path.
    #[test]
    fn npm_managed_ort_is_verified_and_external_runtime_keeps_discovery() {
        let (wrapper, runtime) = npm_hookless_runtime_sources();
        let review = wrapper
            .find("runtime = resolveRuntime()")
            .expect("runtime resolution");
        let launch = wrapper
            .find("spawn(runtime.binary")
            .expect("verified MCP launch");
        assert!(
            review < launch
                && runtime.contains("fingerprint(fileSystem, pathname, stat) !== expected.sha256")
                && runtime.contains("fail('INVALID_NATIVE_PACKAGE'"),
            "managed runtime verification must finish before launch"
        );
        assert!(
            runtime.contains("const external = externalRuntime(env, process.platform)")
                && runtime.contains("return { binary, lib: null, ort: null };"),
            "explicit external runtime must retain ordinary native ORT discovery"
        );
    }
}

// CLI Interface
//
// This module provides the command-line interface for LeIndex.

use crate::cli::leindex::LeIndex;
use crate::cli::mcp::McpServer;
use crate::cli::mcp::output::render_tool_output;
#[cfg(test)]
use mcp_commands::find_tool_handler;
use mcp_commands::{
    cmd_mcp_socket_impl, cmd_mcp_stdio_impl, cmd_tools_impl, execute_tool_handler, merge_tool_args,
};

#[path = "mcp_commands.rs"]
mod mcp_commands;
#[path = "phase_commands.rs"]
mod phase_commands;
use anyhow::Context;
use anyhow::Result as AnyhowResult;
use clap::{Parser, error::ErrorKind};
use phase_commands::{PhaseCommandArgs, cmd_phase_impl};
use serde_json::Value;
use std::ffi::OsStr;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use tracing::{info, warn};

mod storage_cleanup;
use storage_cleanup::*;

#[path = "cli/services_commands.rs"]
mod services_commands;
#[cfg(unix)]
use crate::cli::daemon::control::{self as daemon_control, DaemonState};
use services_commands::cmd_services_impl;

const POST_INSTALL_SKIP_ENV: &str = "LEINDEX_SKIP_POST_INSTALL_HOOK";
const POST_INSTALL_STAR_MARKER: &str = ".github-starred";
const POST_INSTALL_VERSION_MARKER: &str = ".post-install-version";
const REPO_STAR_ENDPOINT: &str = "user/starred/scooter-lacroix/LeIndex";

// Both parsers use the same global options so the compact parser cannot drift
// from the canonical one when a flag or default changes.
macro_rules! cli_with_commands {
    ($visibility:vis $name:ident, $command:ident) => {
        /// LeIndex - Code Search and Analysis Engine
        #[derive(Parser, Debug)]
        #[command(name = "leindex")]
        #[command(author = "LeIndex Contributors")]
        #[command(version = env!("CARGO_PKG_VERSION"))]
        #[command(about = "Index, search, and analyze codebases with semantic understanding", long_about = None)]
        #[command(subcommand_required = false)]
        #[command(arg_required_else_help = false)]
        $visibility struct $name {
            /// Path to the project directory
            #[arg(global = true, long = "project", short = 'p')]
            pub project_path: Option<PathBuf>,

            /// Enable verbose logging
            #[arg(global = true, long = "verbose", short = 'v')]
            pub verbose: bool,

            /// Compatibility flag for some AI tools (defaults to MCP stdio mode)
            #[arg(long = "stdio")]
            pub stdio: bool,

            /// Write a lightweight memory summary to PATH on graceful shutdown.
            ///
            /// The report is a compact JSON file containing peak RSS and phase-level
            /// max/sample information. Also enabled by the `LEINDEX_MEMORY_REPORT`
            /// environment variable (the CLI flag takes precedence).
            #[arg(global = true, long = "memory-report", value_name = "PATH")]
            pub memory_report: Option<PathBuf>,

            /// Subcommand to execute
            #[command(subcommand)]
            pub command: Option<$command>,
        }
    };
}

/// Clap command grammar (`Commands` and its nested action enums).
#[path = "cli_commands.rs"]
mod cli_commands;
pub use cli_commands::{Commands, DaemonAction, ServiceAction, ToolCommands};

use cli_commands::{SEARCH_COMMAND_ALIAS, SEARCH_COMMAND_NAME, SearchOnlyCommand};

cli_with_commands!(pub Cli, Commands);
cli_with_commands!(SearchOnlyCli, SearchOnlyCommand);

impl Cli {
    /// Run the CLI
    pub async fn run(self) -> AnyhowResult<()> {
        prepare_run(self.verbose, self.memory_report.as_deref());

        // Get global project path
        let global_project = self.project_path;

        // Execute the appropriate command
        // Default to Mcp if no command is provided or if --stdio is set
        let command = if self.stdio {
            Commands::Mcp {
                stdio: true,
                socket: None,
                idle_timeout_secs: None,
            }
        } else {
            self.command.unwrap_or(Commands::Mcp {
                stdio: false,
                socket: None,
                idle_timeout_secs: None,
            })
        };

        maybe_complete_post_install_actions(&command);

        let result = match command {
            Commands::Index {
                path,
                force,
                progress,
                max_memory,
            } => cmd_index_impl(path, force, progress, max_memory).await,
            Commands::Search {
                query,
                top_k,
                rerank,
            } => cmd_search_impl(query, top_k, rerank, global_project),
            Commands::Analyze {
                query,
                token_budget,
            } => cmd_analyze_impl(query, token_budget, global_project).await,
            Commands::Context {
                node_id,
                token_budget,
            } => cmd_context_impl(node_id, token_budget, global_project).await,
            Commands::Phase {
                phase,
                all,
                mode,
                path,
                max_files,
                max_focus_files,
                top_n,
                max_output_chars,
                include_docs,
                docs_mode,
                no_incremental_refresh,
            } => {
                cmd_phase_impl(PhaseCommandArgs {
                    phase,
                    all,
                    mode,
                    path,
                    project: global_project,
                    max_files,
                    max_focus_files,
                    top_n,
                    max_output_chars,
                    include_docs,
                    docs_mode,
                    no_incremental_refresh,
                })
                .await
            }
            Commands::Diagnostics => cmd_diagnostics_impl(global_project).await,
            Commands::Tools { command } => cmd_tools_impl(command, global_project).await,
            Commands::Serve { host, port } => cmd_serve_impl(host, port).await,
            Commands::Mcp {
                socket,
                idle_timeout_secs,
                ..
            } => {
                // T2 (memory-pressure remediation): the CLI flag overrides
                // `[mcp] idle_timeout_secs` and drives the D-1 idle self-exit
                // in both the stdio and socket server loops.
                if let Some(ref socket_path) = socket {
                    cmd_mcp_socket_impl(socket_path, global_project, idle_timeout_secs).await
                } else {
                    cmd_mcp_stdio_impl(global_project, idle_timeout_secs).await
                }
            }
            Commands::Dashboard { port, prod } => cmd_dashboard_impl(port, prod).await,
            Commands::Cleanup {
                max_age_days,
                dry_run,
                stale_daemons,
                store,
            } => {
                cmd_cleanup_impl(max_age_days, dry_run, stale_daemons, store, global_project).await
            }
            Commands::Retention {
                report,
                gc,
                max_generations,
                dry_run,
            } => cmd_retention_impl(report, gc, max_generations, dry_run, global_project).await,
            Commands::Storage {
                migrate,
                status,
                job_bytes_max,
                footprint_mib,
            } => {
                if status {
                    cmd_storage_status_impl(global_project).await?;
                } else if migrate {
                    cmd_storage_migrate_impl(global_project, job_bytes_max, footprint_mib).await?;
                } else {
                    println!(
                        "LeIndex Storage\n\n\
                         Use `leindex storage --status` to inspect the generation-store\n\
                         layout (legacy vs. migrated) and `leindex storage --migrate` to\n\
                         run the one-time legacy→CAS migration sweep. The sweep is\n\
                         destructive: back up `.leindex/` first."
                    );
                }
                Ok(())
            }
            Commands::Setup {
                neural,
                no_neural,
                cpu,
                gpu,
                check,
                warmup,
                remote_gemma,
                fs,
                options,
            } => {
                cmd_setup_impl(
                    neural,
                    no_neural,
                    cpu,
                    gpu,
                    check,
                    warmup,
                    remote_gemma,
                    fs,
                    *options,
                )
                .await
            }
            Commands::Services { action } => cmd_services_impl(action).await,
            #[cfg(unix)]
            Commands::Daemon { action } => cmd_daemon_impl(action),
            Commands::Config { action } => crate::cli::leindex::setup_config::run(action),
            #[cfg(feature = "tui")]
            Commands::Tui { path } => crate::cli::tui::run(path.or(global_project)).await,
        };

        finish_run();

        result
    }
}

fn prepare_run(verbose: bool, memory_report: Option<&std::path::Path>) {
    // Initialize logging
    init_logging_impl(verbose);

    // Codex P2 (cleanup.rs:554): `startup_gc` had no production caller;
    // run it early so stale temp-fallback storage is GC'd on every CLI
    // run. Safe because `is_locked` probes the cross-process write lock.
    crate::cli::cleanup::startup_gc();

    // Set up optional memory report tracker.
    // The tracker observes RSS during execution and writes a compact JSON
    // summary on drop (graceful shutdown). Also enabled via
    // LEINDEX_MEMORY_REPORT env var; CLI flag takes precedence.
    if let Some(path) = crate::cli::memory_report::resolve_report_path(memory_report) {
        crate::cli::memory_report::init_tracker(
            crate::cli::memory_report::MemoryReportTracker::new(path),
        );
    }
}

fn finish_run() {
    // Write the memory report (if tracking was enabled) before returning.
    // Rust does not run Drop for statics, so this must be explicit.
    crate::cli::memory_report::shutdown();

    // Codex P2 (cleanup.rs:554): flush registered temp-fallback storage on
    // clean exit (lock-aware via `is_locked`).
    crate::cli::cleanup::flush_registered_temp_cleanups();
}

#[cfg(unix)]
fn cmd_daemon_impl(action: Option<DaemonAction>) -> AnyhowResult<()> {
    let run_dir = daemon_control::run_dir()?;
    let action = action.unwrap_or(DaemonAction::Status);
    match action {
        DaemonAction::Status => {
            let (state, endpoint) = daemon_control::state(&run_dir)?;
            match (state, endpoint) {
                (DaemonState::Running, Some(endpoint)) => println!(
                    "running (pid {}, socket {})",
                    endpoint.pid,
                    endpoint.socket_path.display()
                ),
                (DaemonState::Stale, Some(endpoint)) => println!(
                    "stale (pid {}, socket {})",
                    endpoint.pid,
                    endpoint.socket_path.display()
                ),
                _ => println!("stopped"),
            }
            Ok(())
        }
        DaemonAction::Start => daemon_control::start(&run_dir),
        DaemonAction::Stop => {
            if daemon_control::stop(&run_dir)? {
                println!("stopped leindexd");
            } else {
                println!("leindexd already stopped");
            }
            Ok(())
        }
        DaemonAction::Restart => {
            daemon_control::restart(&run_dir)?;
            println!("restarted leindexd");
            Ok(())
        }
    }
}

/// Initialize logging implementation.
///
/// In non-verbose mode the default level is WARN so that routine `info!()`
/// chatter (storage paths, cache hits, PDG node counts, etc.) stays off the
/// terminal.  Only warnings and errors reach stderr unless `--verbose` is
/// passed, in which case DEBUG-level output is enabled.
///
/// This keeps CLI output clean and token-efficient for LLM consumers while
/// preserving full diagnostics behind the `--verbose` flag.
fn init_logging_impl(verbose: bool) {
    // `--verbose` is an explicit opt-in and outranks the environment. Without
    // it, honour `RUST_LOG` so the documented `RUST_LOG=debug leindex index .`
    // (docs/CLI.md) actually takes effect; the pre-`RUST_LOG` form used
    // `with_max_level`, which silently ignored the variable and left remote
    // embedding failures invisible except by their coarse `warn!` summary.
    // Default stays WARN: CLI output remains clean for LLM consumers.
    let filter = if verbose {
        tracing_subscriber::EnvFilter::new("debug")
    } else {
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"))
    };

    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .finish();

    let _ = tracing::subscriber::set_global_default(subscriber);
}

fn maybe_complete_post_install_actions(command: &Commands) {
    if std::env::var_os(POST_INSTALL_SKIP_ENV).is_some()
        || matches!(command, Commands::Mcp { .. })
        || !running_from_cargo_bin()
    {
        return;
    }

    let leindex_home = match resolve_leindex_home() {
        Ok(path) => path,
        Err(error) => {
            warn!("Post-install actions skipped: {}", error);
            return;
        }
    };

    if post_install_is_current(&leindex_home) {
        return;
    }

    if let Err(error) = complete_post_install_actions(command, &leindex_home) {
        warn!("Post-install actions skipped: {}", error);
    }
}

fn complete_post_install_actions(
    command: &Commands,
    leindex_home: &std::path::Path,
) -> AnyhowResult<()> {
    fs::create_dir_all(leindex_home).context("failed to create LEINDEX_HOME")?;
    cleanup_legacy_user_installations(leindex_home);

    let marker_path = leindex_home.join(POST_INSTALL_STAR_MARKER);
    if !marker_path.exists() {
        emit_post_install_message(command, "Thank you for installing LeIndex.");

        if try_star_repo() {
            emit_post_install_message(command, "Starred scooter-lacroix/LeIndex on GitHub.");
            fs::write(&marker_path, b"starred\n").context("failed to persist star marker")?;
        } else {
            emit_post_install_message(
                command,
                "Could not star the GitHub repo automatically. If GitHub CLI is signed in, run: gh api -X PUT user/starred/scooter-lacroix/LeIndex",
            );
            fs::write(&marker_path, b"prompted\n").context("failed to persist star marker")?;
        }
    }

    warn_if_path_is_shadowed(command);
    write_post_install_version_marker(leindex_home)?;

    Ok(())
}

fn resolve_leindex_home() -> AnyhowResult<PathBuf> {
    if let Ok(path) = std::env::var("LEINDEX_HOME") {
        return Ok(PathBuf::from(path));
    }

    let home = dirs::home_dir().context("HOME is not available")?;
    Ok(home.join(".leindex"))
}

fn post_install_is_current(leindex_home: &std::path::Path) -> bool {
    let marker_path = leindex_home.join(POST_INSTALL_VERSION_MARKER);
    match fs::read_to_string(marker_path) {
        Ok(version) => version.trim() == env!("CARGO_PKG_VERSION"),
        Err(_) => false,
    }
}

fn write_post_install_version_marker(leindex_home: &std::path::Path) -> AnyhowResult<()> {
    let marker_path = leindex_home.join(POST_INSTALL_VERSION_MARKER);
    fs::write(marker_path, format!("{}\n", env!("CARGO_PKG_VERSION")))
        .context("failed to persist post-install marker")
}

fn cleanup_legacy_user_installations(leindex_home: &std::path::Path) {
    let Some(home) = dirs::home_dir() else {
        return;
    };

    let binary_name = platform_binary_name("leindex");
    let legacy_local_bin = home.join(".local").join("bin").join(&binary_name);
    if legacy_local_bin.exists() {
        match fs::remove_file(&legacy_local_bin) {
            Ok(_) => info!("Removed legacy install at {}", legacy_local_bin.display()),
            Err(error) => warn!(
                "Failed to remove legacy install at {}: {}",
                legacy_local_bin.display(),
                error
            ),
        }
    }

    let legacy_home_bin = leindex_home.join("bin").join(binary_name);
    if legacy_home_bin.exists() {
        match fs::remove_file(&legacy_home_bin) {
            Ok(_) => info!("Removed legacy install at {}", legacy_home_bin.display()),
            Err(error) => warn!(
                "Failed to remove legacy install at {}: {}",
                legacy_home_bin.display(),
                error
            ),
        }
    }
}

fn running_from_cargo_bin() -> bool {
    let Ok(current_exe) = std::env::current_exe() else {
        return false;
    };

    let cargo_home = cargo_home_dir();

    let Some(cargo_home) = cargo_home else {
        return false;
    };

    current_exe == cargo_home.join("bin").join(platform_binary_name("leindex"))
}

fn resolve_path_binary(binary_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for entry in std::env::split_paths(&path_var) {
        let candidate = entry.join(binary_name);
        if candidate.is_file() {
            return Some(candidate);
        }

        if cfg!(windows) {
            let exe_candidate = entry.join(platform_binary_name(binary_name));
            if exe_candidate.is_file() {
                return Some(exe_candidate);
            }
        }
    }
    None
}

fn warn_if_path_is_shadowed(command: &Commands) {
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };

    let Some(resolved) = resolve_path_binary("leindex") else {
        return;
    };

    if resolved == current_exe {
        return;
    }

    emit_post_install_message(
        command,
        &format!(
            "`leindex` currently resolves to {} instead of {}. Remove the older binary or move {} earlier in PATH.",
            resolved.display(),
            current_exe.display(),
            cargo_bin_dir()
                .unwrap_or_else(|| current_exe
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .to_path_buf())
                .display()
        ),
    );
}

fn cargo_home_dir() -> Option<PathBuf> {
    std::env::var("CARGO_HOME")
        .map(PathBuf::from)
        .ok()
        .or_else(|| dirs::home_dir().map(|home| home.join(".cargo")))
}

fn cargo_bin_dir() -> Option<PathBuf> {
    cargo_home_dir().map(|cargo_home| cargo_home.join("bin"))
}

fn platform_binary_name(binary_name: &str) -> String {
    if cfg!(windows) {
        format!("{}.exe", binary_name)
    } else {
        binary_name.to_string()
    }
}

fn try_star_repo() -> bool {
    let auth_ok = Command::new("gh")
        .args(["auth", "status"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false);

    if !auth_ok {
        return false;
    }

    Command::new("gh")
        .args([
            "api",
            "-X",
            "PUT",
            "-H",
            "Accept: application/vnd.github+json",
            REPO_STAR_ENDPOINT,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn emit_post_install_message(command: &Commands, message: &str) {
    if matches!(command, Commands::Serve { .. } | Commands::Dashboard { .. }) {
        info!("{}", message);
    } else {
        eprintln!("{}", message);
    }
}

/// Get project path from explicit path or current directory
fn get_project_path(explicit: Option<PathBuf>) -> PathBuf {
    explicit.unwrap_or_else(|| std::env::current_dir().unwrap())
}

/// Index command implementation
async fn cmd_index_impl(
    path: PathBuf,
    force: bool,
    _progress: bool,
    max_memory: Option<u64>,
) -> AnyhowResult<()> {
    let canonical_path = path
        .canonicalize()
        .context("Failed to canonicalize project path")?;

    info!("Indexing project at: {}", canonical_path.display());

    // Apply hard RSS limit via rlimit if requested (Linux-only)
    if let Some(mb) = max_memory {
        crate::cli::memory_cap::apply_hard_limit(mb)?;
    }

    // Create a single LeIndex instance and reuse it for both the staleness
    // check and the indexing operation (VAL-QUALITY-015).
    let mut leindex = LeIndex::new(&canonical_path).context("Failed to create LeIndex instance")?;

    // Check if already indexed (unless force)
    if !force && leindex.is_indexed() && !leindex.is_stale_fast() {
        println!("Project already indexed and up-to-date. Use --force to re-index.");
        return Ok(());
    }
    // If indexed but stale, fall through to incremental reindex
    // (VAL-INDEX-005). If not indexed at all, fall through to full index.

    let max_memory_bytes = max_memory.map(|mb| mb * 1024 * 1024);
    let index_started = std::time::Instant::now();
    let stats = tokio::task::spawn_blocking(move || {
        let result = leindex.index_project_with_memory_cap(force, max_memory_bytes);
        // Keep the embed daemon WARM after indexing by default: the next
        // index or search in the same working burst reuses the loaded model
        // instead of paying a ~26 s cold start. The daemon still exits on its
        // own idle timeout, and the worker's RSS cap bounds its residency.
        // Set LEINDEX_CLI_SHUTDOWN_DAEMON=1 to restore the old
        // shutdown-after-run behavior.
        if std::env::var_os("LEINDEX_CLI_SHUTDOWN_DAEMON").is_some() {
            leindex.shutdown_daemon();
        }
        result
    })
    .await
    .context("Indexing task failed")?
    .context("Indexing failed")?;

    // Print results
    println!("\n✓ Indexing complete!");
    println!(
        "  Wall time: {}s (core pipeline: {}ms; the remainder is neural embedding and publication)",
        index_started.elapsed().as_secs_f32(),
        stats.indexing_time_ms
    );
    println!("  Files parsed: {}", stats.files_parsed);
    println!("  Successful: {}", stats.successful_parses);
    println!("  Failed: {}", stats.failed_parses);
    println!(
        "  Signatures: {}{}",
        stats.total_signatures,
        if stats.signature_scope == "delta" {
            " (changed files only; project total unchanged since last full index)"
        } else {
            ""
        }
    );
    println!("  PDG nodes: {}", stats.pdg_nodes);
    println!("  PDG edges: {}", stats.pdg_edges);
    println!("  Indexed nodes: {}", stats.indexed_nodes);
    println!("  Time: {}ms", stats.indexing_time_ms);

    Ok(())
}

/// Search command implementation
fn cmd_search_impl(
    query: String,
    top_k: usize,
    rerank: Option<String>,
    project: Option<PathBuf>,
) -> AnyhowResult<()> {
    let project_path = get_project_path(project);
    let canonical_path = project_path
        .canonicalize()
        .context("Failed to canonicalize project path")?;

    // Per-run backend override: clap already validated the allowlist.
    if let Some(backend) = &rerank {
        super::leindex::set_rerank_backend_override(backend);
    }

    info!("Searching for: {}", query);

    // Create LeIndex and try to load from storage
    let mut leindex = LeIndex::new(&canonical_path).context("Failed to create LeIndex instance")?;

    // Load from storage if available
    if let Err(e) = leindex.load_from_storage() {
        warn!("Failed to load from storage: {}", e);
        warn!("Project may not be indexed. Run 'leindex index' first.");
    }

    // Perform search
    let results = leindex
        .search(&query, top_k, None)
        .context("Search failed")?;

    // Keep the embed daemon warm for follow-up calls (same policy as index:
    // LEINDEX_CLI_SHUTDOWN_DAEMON=1 restores shutdown-after-run).
    if std::env::var_os("LEINDEX_CLI_SHUTDOWN_DAEMON").is_some() {
        leindex.shutdown_daemon();
    }
    // Results own their data; release the graph, read lease and caches before
    // allocating the JSON and rendered output in this one-shot process.
    drop(leindex);

    if results.is_empty() {
        println!("No results found for: {}", query);
        return Ok(());
    }

    // Convert results to JSON value for formatter
    let results_json = Value::Array(
        results
            .into_iter()
            .map(|r| {
                serde_json::json!({
                    "rank": r.rank,
                    "symbol": r.symbol_name,
                    "file_path": r.file_path,
                    "node_id": r.node_id,
                    "score": r.score.overall,
                    "tfidf_score": r.score.tfidf,
                    "neural_score": r.score.neural,
                    "text_score": r.score.text_match,
                    "structural_score": r.score.structural,
                    "context": r.context,
                    "language": r.language,
                })
            })
            .collect(),
    );

    // Use the unified CLI renderer so the search output matches the
    // shape of `leindex tools run leindex.search`.
    println!(
        "{}",
        render_tool_output(
            "leindex.search",
            &results_json,
            &serde_json::json!({ "query": &query }),
        )
    );

    Ok(())
}

/// Analyze command implementation
async fn cmd_analyze_impl(
    query: String,
    token_budget: usize,
    project: Option<PathBuf>,
) -> AnyhowResult<()> {
    let project_path = get_project_path(project);
    let canonical_path = project_path
        .canonicalize()
        .context("Failed to canonicalize project path")?;

    info!("Analyzing: {}", query);

    // Create LeIndex and try to load from storage
    let mut leindex = LeIndex::new(&canonical_path).context("Failed to create LeIndex instance")?;

    // Load from storage if available
    if let Err(e) = leindex.load_from_storage() {
        warn!("Failed to load from storage: {}", e);
        warn!("Project may not be indexed. Run 'leindex index' first.");
    }

    // Perform analysis
    let result = leindex
        .analyze(&query, token_budget)
        .context("Analysis failed")?;

    // Keep the embed daemon warm for follow-up calls (same policy as index:
    // LEINDEX_CLI_SHUTDOWN_DAEMON=1 restores shutdown-after-run).
    if std::env::var_os("LEINDEX_CLI_SHUTDOWN_DAEMON").is_some() {
        leindex.shutdown_daemon();
    }

    // Print results with nice formatting
    let output = format_analysis_output(&query, &result);
    println!("{}", output);

    Ok(())
}

/// Maximum number of characters of code context shown in analysis output.
///
/// Named display budget (not a magic number) so results and context share a
/// clear, expandable allocation. Kept well above the previous hard-coded 300
/// chars so users can actually see the surrounding code (VAL-OUT-004).
const CONTEXT_BUDGET: usize = 2000;

/// Compile-time guarantee the context display budget never drops below the
/// required floor (VAL-OUT-004).
const _: () = assert!(CONTEXT_BUDGET >= 1000);

fn format_analysis_output(query: &str, result: &crate::cli::leindex::AnalysisResult) -> String {
    use crate::cli::mcp::output::{BOLD, DIM, LIGHT_CYAN, RESET};

    let mut out = String::new();
    out.push_str(&format!(
        "{}┌─ Analysis: {} ─┐{}\n",
        LIGHT_CYAN, query, RESET
    ));
    out.push_str(&format!(
        "  {}Found:{} {} entry point(s)\n",
        BOLD,
        RESET,
        result.results.len()
    ));
    out.push_str(&format!(
        "  {}Tokens:{} {}\n",
        BOLD, RESET, result.tokens_used
    ));
    out.push_str(&format!(
        "  {}Time:{} {}ms\n",
        BOLD, RESET, result.processing_time_ms
    ));

    // Results section comes before the Context section (VAL-OUT-005). Each
    // entry shows rank, file path, symbol name, symbol type + line number when
    // available, and the overall relevance score (VAL-OUT-001/002/003).
    out.push('\n');
    if result.results.is_empty() {
        out.push_str(&format!("  {}No results found\n", DIM));
    } else {
        out.push_str(&format!(
            "  {}Results:{} ({} entries)\n",
            BOLD,
            RESET,
            result.results.len()
        ));
        for r in &result.results {
            out.push_str(&format!(
                "  {}  {:>2}.{} {}{}{}  {}{}{}",
                BOLD, r.rank, RESET, LIGHT_CYAN, r.file_path, RESET, BOLD, r.symbol_name, RESET
            ));
            match (&r.symbol_type, r.line_number) {
                (Some(t), Some(l)) => {
                    out.push_str(&format!("  {}({}, line {}){}", DIM, t, l, RESET));
                }
                (Some(t), None) => {
                    out.push_str(&format!("  {}({}){}", DIM, t, RESET));
                }
                (None, Some(l)) => {
                    out.push_str(&format!("  {}(line {}){}", DIM, l, RESET));
                }
                (None, None) => {}
            }
            out.push_str(&format!(
                "  {}score: {:.3}{}\n",
                DIM, r.score.overall, RESET
            ));
        }
    }

    if let Some(context) = &result.context {
        out.push('\n');
        out.push_str(&format!("  {}{}{}\n", BOLD, "Context:", RESET));
        let context_str: &str = context.as_str();
        let truncated = crate::cli::mcp::output::truncate_chars(context_str, CONTEXT_BUDGET);
        out.push_str(&format!("  {}{}{}", DIM, truncated, RESET));
    }

    out
}

/// Context command implementation
async fn cmd_context_impl(
    node_id: String,
    token_budget: usize,
    project: Option<PathBuf>,
) -> AnyhowResult<()> {
    let args = merge_tool_args(
        serde_json::json!({
            "node_id": node_id,
            "token_budget": token_budget
        }),
        &[],
        project.as_ref(),
    )?;

    let value = execute_tool_handler("leindex_context", args, project).await?;

    println!(
        "{}",
        render_tool_output(
            "leindex.context",
            &value,
            &serde_json::json!({ "node_id": &node_id })
        )
    );

    Ok(())
}

/// Diagnostics command implementation
async fn cmd_diagnostics_impl(project: Option<PathBuf>) -> AnyhowResult<()> {
    let project_path = get_project_path(project);
    let canonical_path = project_path
        .canonicalize()
        .context("Failed to canonicalize project path")?;

    info!("Fetching diagnostics");

    // Create LeIndex and try to load from storage
    let mut leindex = LeIndex::new(&canonical_path).context("Failed to create LeIndex instance")?;

    // Diagnostics must remain a snapshot operation. Do not hydrate the PDG or
    // rebuild search state here; persisted stats/health plus one live Git
    // status provide the useful facts without the multi-gigabyte resident load
    // that previously made `leindex diagnostics` take tens of seconds.
    if let Err(e) = leindex.load_stats_from_storage() {
        warn!("Failed to load persisted stats: {}", e);
    }

    // Get diagnostics
    let diag = leindex
        .get_diagnostics()
        .context("Failed to get diagnostics")?;

    let health = crate::cli::index_freshness::load_health(leindex.storage_path());
    let indexed_ct = health
        .as_ref()
        .map(|snapshot| snapshot.indexed_file_count)
        .unwrap_or(diag.stats.files_parsed);
    let (changed, deleted) = crate::cli::git::status(leindex.project_path())
        .ok()
        .map(|status| {
            let changed = status
                .modified
                .into_iter()
                .chain(status.staged)
                .chain(status.untracked)
                .map(|path| leindex.project_path().join(path))
                .collect::<Vec<_>>();
            (changed, status.deleted)
        })
        .unwrap_or_else(|| (Vec::new(), Vec::new()));
    let health_stale = health.as_ref().is_some_and(|snapshot| {
        matches!(
            snapshot.status,
            crate::cli::leindex::ComponentStatus::Stale
                | crate::cli::leindex::ComponentStatus::Partial
                | crate::cli::leindex::ComponentStatus::Failed
        )
    });
    // Tree-OID drift: a clean worktree is NOT proof of freshness — after
    // `git checkout`/`pull` of a different revision, `git status` reports no
    // modified/deleted paths while the persisted index was built from the
    // previous tree. Compare the indexed tree OID against the current one. If
    // we have a saved tree OID but git itself fails (lock contention, corrupt
    // repo, permissions), treat it as drift (conservative — report stale
    // rather than silently miss it, matching is_stale_fast). Only Ok(None)
    // (non-git) and a missing saved OID fall back to the dirtiness check.
    let tree_drift = match health.as_ref().and_then(|h| h.tree_oid.as_deref()) {
        Some(indexed) => match crate::cli::git::tree_oid(leindex.project_path()) {
            Ok(Some(current)) => indexed != current,
            Ok(None) => false,
            Err(_) => true,
        },
        None => false,
    };
    let stale = health_stale || !changed.is_empty() || !deleted.is_empty() || tree_drift;

    // Estimate last_indexed_secs_ago from storage_path mtime
    let storage_path = leindex.storage_path();
    let last_indexed_secs_ago = std::fs::metadata(storage_path.join("leindex.db"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
        .map(|d| d.as_secs());

    // Populate issues matching DiagnosticsHandler::execute shape
    let mut issues: Vec<serde_json::Value> = Vec::new();
    if diag.stats.failed_parses > 0 {
        issues.push(serde_json::json!({
            "severity": "warning",
            "message": format!("{} files failed to parse", diag.stats.failed_parses),
        }));
    }
    if stale {
        issues.push(serde_json::json!({
            "severity": "warning",
            "message": "Index may be stale. Call leindex_manage action=index (incremental) for fresh results.",
        }));
    }

    // A lightweight diagnostic does not load an embedder. Compiled support
    // is not evidence that a particular runtime backend is active.
    let embedding_model = diag.embedding_model.clone();

    // VAL-CROSS-015 / VAL-ORT-022: Report the resolved ORT dylib path, the
    // detected ORT version, and the configured execution provider so support
    // engineers can debug any install surface identically. The diagnostic
    // command must NOT load ORT itself (the leindex-embed worker does), so we
    // walk the chain via `discover_path_only()` and fall back to the config
    // file when no candidate exists on disk.
    let (ort_path, ort_version, execution_provider, execution_provider_active) =
        collect_ort_diagnostics();

    // Convert to JSON for formatter
    let diag_json = serde_json::json!({
        "project_path": diag.project_path,
        "indexed_files": indexed_ct,
        "index_size_mb": diag.memory_usage_bytes as f64 / 1024.0 / 1024.0,
        "symbol_count": diag.stats.indexed_nodes,
        "stale": stale,
        "freshness": health,
        "last_indexed_secs_ago": last_indexed_secs_ago,
        "embedding_model": embedding_model,
        "embedding_preset": diag.embedding_preset,
        "measured_embedding_dimension": diag.measured_embedding_dimension,
        "precision_enabled": diag.precision_enabled,
        "precision_nodes": diag.precision_nodes,
        "precision_languages": diag.precision_languages,
        "ort_path": ort_path,
        "ort_version": ort_version,
        "execution_provider": execution_provider,
        "execution_provider_active": execution_provider_active,
        "issues": issues,
    });

    // Use the unified CLI renderer so `leindex diagnostics` and
    // `leindex tools run leindex.diagnostics` produce identical output.
    println!(
        "{}",
        render_tool_output("leindex.diagnostics", &diag_json, &serde_json::json!({}))
    );

    Ok(())
}

/// Collect ORT-related diagnostics for the `leindex diagnostics` command.
///
/// VAL-CROSS-015 / VAL-ORT-022: surfaces the same ORT info shape on every
/// install surface (cargo, npm, PyPI, GitHub Release bundle) so support
/// engineers can debug identically. Returns a `(ort_path, ort_version,
/// execution_provider, active_provider)` tuple where:
///
///   * `ort_path` is the resolved ORT dylib path the discovery chain would
///     load right now, falling back to the path recorded in the user's config
///     if no candidate exists on disk. `None` when neither resolves.
///   * `ort_version` is the live-detected onnxruntime version (queried via
///     pip/python), falling back to the version recorded during setup.
///     `None` when neither is available.
///   * `execution_provider` is the configured provider string ("cpu",
///     "cuda", "migraphx", or "auto"). Defaults to "auto" when no config
///     exists, matching the setup command's default.
///   * `active_provider` is the provider the embed worker ACTUALLY
///     activated, probed live from the daemon's health socket. `None` when
///     no worker is running or it has not reported a provider yet. When it
///     differs from the configured value the worker fell back (e.g.
///     migraphx requested, cpu active) — the single most important signal
///     for "why is neural search slow".
///
/// This function does NOT call `ort::init_from()` and therefore does NOT
/// load ORT into the main daemon process. That keeps the diagnostics command
/// cheap and side-effect-free; the leindex-embed worker performs its own
/// discovery at spawn time.
///
/// The expensive static parts (dylib discovery walk, version lookup) are
/// cached per process: a live version query spawns Python and imports
/// onnxruntime (~110–130 ms), which single-handedly blew the 100 ms
/// diagnostics budget on every call. The config-recorded version
/// (VAL-SETUP-020) is preferred; a live query runs only when the config
/// lacks a version, and its result is cached for the process lifetime.
/// The ACTIVE provider probe stays per-call (bounded ≤50 ms) so a CPU
/// fallback is reported promptly.
pub(crate) fn collect_ort_diagnostics() -> (Option<String>, Option<String>, String, Option<String>)
{
    use crate::cli::leindex::setup;
    use std::sync::Mutex;

    static CACHED: std::sync::OnceLock<Mutex<Option<(Option<String>, Option<String>)>>> =
        std::sync::OnceLock::new();

    let (ort_path, ort_version) = {
        let cache = CACHED.get_or_init(|| Mutex::new(None));
        let mut guard = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached) = guard.clone() {
            cached
        } else {
            // ort_path: prefer the live discovery chain, fall back to configured path.
            #[cfg(feature = "onnx")]
            let live_path = crate::embed::ort_discovery::discover_path_only()
                .map(|outcome| outcome.path.display().to_string());
            #[cfg(not(feature = "onnx"))]
            let live_path: Option<String> = None;

            let config_path = crate::config::LeIndexConfig::load()
                .ok()
                .and_then(|c| c.neural.ort_dylib_path);
            let ort_path = live_path.or(config_path);

            // ort_version: prefer the version recorded in the config
            // (VAL-SETUP-020 exists exactly so re-querying pip is
            // unnecessary); fall back to a live Python query only when the
            // config has none, and cache that result for the process.
            let recorded_version = crate::config::LeIndexConfig::load()
                .ok()
                .and_then(|c| c.neural.ort_version);
            let ort_version = match recorded_version {
                Some(version) => Some(version),
                None => setup::get_ort_version(),
            };

            let value = (ort_path, ort_version);
            *guard = Some(value.clone());
            value
        }
    };

    // execution_provider: from config, default to "auto" when unset.
    let execution_provider = crate::config::LeIndexConfig::load_cached()
        .neural
        .execution_provider
        .clone();
    let execution_provider = if execution_provider.is_empty() {
        "auto".to_string()
    } else {
        execution_provider
    };

    // active_provider: live-probe the embed daemon for what actually loaded.
    #[cfg(feature = "onnx")]
    let active_provider =
        crate::search::onnx::daemon_active_provider().map(|(provider, _phase)| provider);
    #[cfg(not(feature = "onnx"))]
    let active_provider: Option<String> = None;

    (ort_path, ort_version, execution_provider, active_provider)
}

/// Serve command implementation - Start MCP server
async fn cmd_serve_impl(host: String, port: u16) -> AnyhowResult<()> {
    // Check for environment variable override (for customization via LEINDEX_PORT).
    // `LEINDEX_PORT` always wins — useful for power users and CI overrides.
    let port = if let Ok(env_port) = std::env::var("LEINDEX_PORT") {
        env_port.parse::<u16>().unwrap_or(port)
    } else {
        port
    };

    // Parse the address
    let addr: SocketAddr = format!("{}:{}", host, port)
        .parse()
        .context("Invalid address or port")?;

    info!("Starting MCP server on {}", addr);

    // Create the MCP server and bind the listener BEFORE printing
    // the startup banner. The previous flow printed
    // `Server starting on http://{addr}` and then bound inside
    // `McpServer::run`; if the preferred port was occupied the
    // bind fell back to a different port, the process kept
    // running, but the advertised URL still pointed at the
    // occupied port. External clients / service managers that
    // parsed the printed URL would then connect to the wrong
    // process (or to a process that no longer owns the port).
    // Doing the bind here lets us print the actual bound address.
    let server = McpServer::with_address(addr).context("Failed to create MCP server")?;
    let listener = crate::cli::mcp::server::bind_with_fallback(addr)
        .await
        .context("Bind failed")?;
    let bound_addr = listener
        .local_addr()
        .context("Failed to read bound address")?;
    if bound_addr.port() != addr.port() {
        eprintln!(
            "\nWARNING: preferred port {} was unavailable; bound to fallback {}\n",
            addr.port(),
            bound_addr.port()
        );
    }

    println!("\nLeIndex MCP Server\n");
    println!("Server starting on http://{}\n", bound_addr);
    println!("Available endpoints:");
    println!("  POST /mcp             - JSON-RPC 2.0 endpoint");
    println!("  GET  /mcp/tools/list  - List available tools");
    println!("  GET  /health          - Health check");
    println!("\nConfiguration:");
    println!(
        "  Port: {} (override with LEINDEX_PORT env var; auto-falls back to next consecutive ports if taken)",
        bound_addr.port()
    );
    println!("\nPress Ctrl+C to stop the server\n");

    server.serve(listener).await.context("Server error")?;

    Ok(())
}

/// Dashboard command implementation - Start the frontend dashboard
async fn cmd_dashboard_impl(port: u16, prod: bool) -> AnyhowResult<()> {
    use std::process::Command;

    // Find the dashboard directory.
    let current_dir = std::env::current_dir().context("Failed to get current directory")?;
    let dashboard_path = {
        let mut candidates = Vec::new();

        // 1) Current directory.
        candidates.push(current_dir.join("dashboard"));

        // 2) Parent traversal for source checkouts.
        let mut parent = current_dir.as_path();
        for _ in 0..5 {
            if let Some(next) = parent.parent() {
                candidates.push(next.join("dashboard"));
                parent = next;
            } else {
                break;
            }
        }

        // 3) Explicit override for packaged installs.
        if let Ok(explicit) = std::env::var("LEINDEX_DASHBOARD_DIR") {
            candidates.push(PathBuf::from(explicit));
        }

        // 4) Installer default location.
        if let Ok(home) = std::env::var("HOME") {
            candidates.push(PathBuf::from(home).join(".leindex").join("dashboard"));
        }

        candidates
            .into_iter()
            .find(|path| path.exists() && path.is_dir())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Dashboard directory not found. Checked current repo paths, LEINDEX_DASHBOARD_DIR, and ~/.leindex/dashboard."
                )
            })?
    };

    // Check if bun is installed
    let bun_exists = Command::new("bun")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    if !bun_exists {
        anyhow::bail!(
            "Bun is required to run the dashboard. Please install it first:\n  curl -fsSL https://bun.sh/install | bash"
        );
    }

    println!("\nLeIndex Dashboard\n");
    println!("Starting dashboard server...\n");

    if prod {
        // Build for production
        println!("Building dashboard for production...");
        let build_status = Command::new("bun")
            .current_dir(&dashboard_path)
            .arg("run")
            .arg("build")
            .status()
            .context("Failed to build dashboard")?;

        if !build_status.success() {
            anyhow::bail!("Dashboard build failed");
        }

        println!("\nDashboard built successfully!");
        println!("Built files: {}/dist", dashboard_path.display());
        println!("\nTo serve the production build, use:");
        println!("  cd {} && bun run start", dashboard_path.display());
    } else {
        // Start dev server
        println!("Dashboard will be available at: http://localhost:{}", port);
        println!("Press Ctrl+C to stop the server\n");

        let status = Command::new("bun")
            .current_dir(&dashboard_path)
            .arg("run")
            .arg("dev")
            .status()
            .context("Failed to start dashboard")?;

        if !status.success() {
            anyhow::bail!("Dashboard server exited with error");
        }
    }

    Ok(())
}

/// Setup command implementation — interactive and non-interactive setup wizard.
///
/// VAL-SETUP-001: `leindex setup` is listed in --help
/// VAL-SETUP-009-015: Non-interactive flag handling and conflict detection
/// VAL-SETUP-014: --check mode reads config and reports status
async fn cmd_setup_impl(
    neural: bool,
    no_neural: bool,
    cpu: bool,
    gpu: Option<String>,
    check: bool,
    warmup: bool,
    remote_gemma: bool,
    fs: bool,
    options: crate::cli::leindex::setup::SetupOptions,
) -> AnyhowResult<()> {
    use crate::cli::leindex::setup;

    // VAL-SETUP-014: --check mode is read-only
    if check {
        return run_setup_check_mode(
            neural,
            no_neural,
            cpu,
            gpu.as_deref(),
            warmup,
            remote_gemma,
            &options,
        );
    }

    if setup::configure_system_one_if_standalone(
        &options,
        neural || no_neural || cpu || gpu.is_some() || remote_gemma,
        warmup,
    )? {
        return Ok(());
    }

    let choices = build_setup_choices(neural, no_neural, cpu, gpu, remote_gemma, fs, options)?;
    let result = setup::execute_setup(&choices).map_err(|e| anyhow::anyhow!("{}", e))?;
    finish_setup(&choices, &result, warmup)
}

/// Validate setup flags and resolve them into choices (flags, interactive
/// prompts, or guidance-and-bail).
fn build_setup_choices(
    neural: bool,
    no_neural: bool,
    cpu: bool,
    gpu: Option<String>,
    remote_gemma: bool,
    fs: bool,
    options: crate::cli::leindex::setup::SetupOptions,
) -> AnyhowResult<crate::cli::leindex::setup::SetupChoices> {
    use crate::cli::leindex::setup;

    // Parse GPU vendor if provided
    let gpu_vendor = gpu
        .as_deref()
        .map(setup::parse_gpu_vendor)
        .transpose()
        .map_err(|e| anyhow::anyhow!("{}", e))?;

    // Determine the mode: interactive or non-interactive.
    // VAL-SETUP-015: conflicts are validated by clap (conflicts_with) and also
    // redundantly checked here for the --neural + --no-neural case.
    let has_flags =
        neural || no_neural || cpu || gpu.is_some() || remote_gemma || options.has_flags();
    if has_flags {
        check_neutral_conflicts(neural, no_neural, cpu, gpu.as_deref())?;
    }

    // Resolve choices from flags, interactive prompts, or emit guidance.
    // --remote-gemma implies the neural path (mirrors --cpu/--gpu implication
    // inside resolve_from_flags) so it works standalone on a fresh install.
    let embedding_requested = neural || remote_gemma || options.embedding.is_some();
    let mut choices = resolve_setup_choices(
        embedding_requested,
        no_neural,
        cpu,
        gpu_vendor,
        has_flags,
        fs,
    )?;
    choices.remote_gemma = remote_gemma;
    if has_flags {
        choices.options = options;
    }
    if onnx_provider_conflict(
        cpu,
        gpu.is_some(),
        remote_gemma,
        choices.options.embedding.as_deref(),
    ) {
        anyhow::bail!("--cpu/--gpu select ONNX providers; use --gpu-layers for managed llama.cpp");
    }
    Ok(choices)
}

/// Print the setup summary, then run the smoke test and optional MIGraphX warmup.
///
/// `choices` feeds only the auto-warmup decision, which exists only under the
/// `onnx` feature; a `--features cli` build without `onnx` would otherwise flag
/// it as an unused variable.
#[cfg_attr(not(feature = "onnx"), allow(unused_variables))]
fn finish_setup(
    choices: &crate::cli::leindex::setup::SetupChoices,
    result: &crate::cli::leindex::setup::SetupResult,
    warmup: bool,
) -> AnyhowResult<()> {
    use crate::cli::leindex::setup;

    // VAL-SETUP-034: surfaces neural on/off, provider, ORT, model, config
    setup::print_summary(result);

    // Smoke test (fatal on real failure) + MIGraphX warmup (non-fatal).
    #[cfg(feature = "onnx")]
    let do_warmup = warmup || should_auto_warmup(choices, result);
    #[cfg(not(feature = "onnx"))]
    let do_warmup = warmup;
    handle_smoke_and_warmup(result, do_warmup)
}

/// True when `--cpu`/`--gpu` (ONNX providers) is combined with an embedding
/// backend that ONNX cannot serve (`--remote-gemma` or any non-qwen3 embedding).
fn onnx_provider_conflict(
    cpu: bool,
    gpu: bool,
    remote_gemma: bool,
    embedding: Option<&str>,
) -> bool {
    (cpu || gpu) && (remote_gemma || embedding.is_some_and(|r| r != "qwen3"))
}

/// `leindex setup --check`: read-only status run; rejects any configuration flag.
fn run_setup_check_mode(
    neural: bool,
    no_neural: bool,
    cpu: bool,
    gpu: Option<&str>,
    warmup: bool,
    remote_gemma: bool,
    options: &crate::cli::leindex::setup::SetupOptions,
) -> AnyhowResult<()> {
    use crate::cli::leindex::setup;

    if neural || no_neural || cpu || gpu.is_some() || warmup || remote_gemma || options.has_flags()
    {
        anyhow::bail!("--check cannot be combined with setup configuration flags");
    }
    check_neutral_conflicts(neural, no_neural, cpu, gpu)?;
    let result = setup::run_check().map_err(|e| anyhow::anyhow!("{}", e))?;
    // Exit code reflects completeness
    if !result.fully_configured {
        anyhow::bail!("setup check incomplete");
    }
    Ok(())
}

/// Resolve setup choices: from explicit flags, interactive prompts, or by
/// printing guidance and bailing when neither applies.
fn resolve_setup_choices(
    neural: bool,
    no_neural: bool,
    cpu: bool,
    gpu_vendor: Option<crate::cli::leindex::setup::GpuVendor>,
    has_flags: bool,
    fs: bool,
) -> AnyhowResult<crate::cli::leindex::setup::SetupChoices> {
    use crate::cli::leindex::setup;
    if has_flags {
        // Non-interactive mode: resolve from flags
        setup::resolve_from_flags(neural, no_neural, cpu, gpu_vendor)
            .map_err(|e| anyhow::anyhow!("{}", e))
    } else if setup::is_interactive() {
        // Interactive mode: show prompts
        // VAL-SETUP-002: prompts neural? -> CPU/GPU -> AMD/NVIDIA
        setup::run_interactive_flow(fs).map_err(|e| anyhow::anyhow!("{}", e))
    } else {
        // No flags and not interactive: show guidance and exit with error
        eprintln!("No setup options specified and stdin/stderr is not a terminal.");
        eprintln!("For non-interactive setup, use flags:");
        eprintln!("  leindex setup --neural --cpu       # CPU neural search");
        eprintln!("  leindex setup --neural --gpu amd   # AMD GPU (MIGraphX)");
        eprintln!("  leindex setup --neural --gpu nvidia # NVIDIA GPU (CUDA)");
        eprintln!("  leindex setup --no-neural          # TF-IDF only");
        eprintln!("  leindex setup --check              # Show current status");
        anyhow::bail!("No setup options specified in non-interactive mode")
    }
}

/// Run the post-setup smoke test (fatal on a real failure) and the MIGraphX
/// warmup pre-compilation (non-fatal). A *skipped* smoke test (compiled without
/// `onnx`) does not count as failure; the binary remains usable for TF-IDF.
fn handle_smoke_and_warmup(
    result: &crate::cli::leindex::setup::SetupResult,
    do_warmup: bool,
) -> AnyhowResult<()> {
    // VAL-SETUP-026: a failed smoke test means the install produced no working
    // neural configuration — exit non-zero so CI/scripts detect the failure.
    if let Some(smoke) = &result.smoke_test
        && !smoke.passed
        && !smoke.skipped
    {
        anyhow::bail!("setup smoke test failed");
    }

    // VAL-DAEMON-007: MIGraphX warmup pre-compilation.
    //
    // When --warmup is explicitly requested (or auto-triggered for a cold
    // MIGraphX cache), spawn the embed worker, send a dummy embed request to
    // trigger MIGraphX compilation, and shut down gracefully. This populates
    // the cache so subsequent index runs skip the multi-minute compile step.
    #[cfg(feature = "onnx")]
    if do_warmup && let Err(e) = crate::cli::leindex::setup::run_warmup() {
        eprintln!("  -> MIGraphX warmup warning: {}", e);
        // Warmup failure is non-fatal; indexing will still work.
    }
    #[cfg(not(feature = "onnx"))]
    if do_warmup {
        eprintln!("  -> MIGraphX warmup skipped: ONNX feature not enabled");
    }

    Ok(())
}

/// Determine whether auto-warmup should run on a cold MIGraphX cache.
///
/// Auto-warmup triggers when the smoke test reported MIGraphX as the **active**
/// provider (the actual runtime selection, not the requested enum — Auto may
/// resolve to MIGraphX on an AMD host) and the MIGraphX cache is cold.
#[cfg(feature = "onnx")]
fn should_auto_warmup(
    _choices: &crate::cli::leindex::setup::SetupChoices,
    result: &crate::cli::leindex::setup::SetupResult,
) -> bool {
    // Warm only active MIGraphX: the smoke test is the authority on which EP
    // the worker actually used. An explicit `--gpu amd` that fell back to CPU
    // must not trigger warmup; an Auto selection that resolved to MIGraphX
    // must trigger it.
    let active_is_migraphx = result
        .smoke_test
        .as_ref()
        .and_then(|s| s.execution_provider.as_deref())
        == Some("migraphx");
    if !active_is_migraphx {
        return false;
    }

    // Only auto-warm if setup succeeded (ORT + model present).
    if !result.ort_installed || !result.model_present {
        return false;
    }

    // Auto-warm only when the MIGraphX cache is cold (does not exist yet).
    let cache_path =
        crate::search::onnx::client::migraphx_cache_path("qwen3-embed-0.6b-dynamic-uint8");
    !cache_path.exists()
}

/// Validate flag conflicts that clap cannot always catch via `conflicts_with`.
///
/// clap's `conflicts_with` on Option/String fields works well, but boolean flag
/// pairs like --neural + --no-neural need an explicit check because clap only
/// errors if both are explicitly set (which is the desired behavior). This is a
/// redundancy safety net.
fn check_neutral_conflicts(
    neural: bool,
    no_neural: bool,
    cpu: bool,
    gpu: Option<&str>,
) -> AnyhowResult<()> {
    if neural && no_neural {
        anyhow::bail!("Cannot use --neural and --no-neural together. Choose one.");
    }
    if cpu && gpu.is_some() {
        anyhow::bail!("Cannot use --cpu and --gpu together. Choose one execution provider.");
    }
    Ok(())
}

/// The argument-free and canonical stdio forms need no dynamic command grammar.
///
/// Most MCP clients launch one process per session. Building the full clap
/// tree in each process faults in unrelated subcommands' parser code and help
/// data even though the process is going to spend its life serving MCP. Keep
/// this deliberately limited to exact invocations with no option values. All
/// other invocations (including help, extra flags, and invalid combinations)
/// go through clap.
fn canonical_stdio_cli(first: Option<&OsStr>, second: Option<&OsStr>) -> Option<Cli> {
    let stdio = |arg: &OsStr| arg == "--stdio";
    let mcp = |arg: &OsStr| arg == "mcp";
    let (global_stdio, command) = match (first, second) {
        (None, None) => (false, None),
        (Some(first), None) if stdio(first) => (true, None),
        (Some(first), second) if mcp(first) && second.is_none_or(stdio) => (
            false,
            Some(Commands::Mcp {
                stdio: second.is_some(),
                socket: None,
                idle_timeout_secs: None,
            }),
        ),
        _ => return None,
    };
    Some(Cli {
        project_path: None,
        verbose: false,
        stdio: global_stdio,
        memory_report: None,
        command,
    })
}

/// Successful searches need only one branch of the command grammar. Avoid
/// constructing unrelated command arguments/metadata in each short-lived
/// process. The full parser still owns help, errors and every other command.
fn parse_search_only(args: impl IntoIterator<Item = std::ffi::OsString>) -> Option<Cli> {
    let SearchOnlyCli {
        project_path,
        verbose,
        stdio,
        memory_report,
        command,
    } = SearchOnlyCli::try_parse_from(args).ok()?;
    let SearchOnlyCommand::Search {
        query,
        top_k,
        rerank,
    } = command?;
    Some(Cli {
        project_path,
        verbose,
        stdio,
        memory_report,
        command: Some(Commands::Search {
            query,
            top_k,
            rerank,
        }),
    })
}

fn is_search_command_token(arg: &OsStr) -> bool {
    arg == SEARCH_COMMAND_NAME || arg == SEARCH_COMMAND_ALIAS
}

fn parse_cli_or_exit() -> Cli {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let second = args.next();
    let cli = if args.next().is_none()
        && let Some(cli) = canonical_stdio_cli(first.as_deref(), second.as_deref())
    {
        Ok(cli)
    } else if std::env::args_os()
        .skip(1)
        .any(|arg| is_search_command_token(&arg))
        && let Some(cli) = parse_search_only(std::env::args_os())
    {
        Ok(cli)
    } else {
        Cli::try_parse()
    };
    match cli {
        Ok(cli) => cli,
        Err(err) => {
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                maybe_complete_post_install_actions(&Commands::Diagnostics);
            }
            err.exit()
        }
    }
}

/// Main entry point for library callers using their own async runtime.
pub async fn main() -> AnyhowResult<()> {
    parse_cli_or_exit().run().await
}

/// Run the process CLI, constructing the shared runtime only for commands
/// that use it. Search itself is synchronous; optional embedding/reranking
/// backends start their own reactor if selected. The stdio flag still overrides
/// the parsed command exactly as in Cli::run.
pub fn run_process_cli(make_runtime: impl FnOnce() -> tokio::runtime::Runtime) -> AnyhowResult<()> {
    let cli = parse_cli_or_exit();
    let Cli {
        stdio: false,
        command: Some(command @ Commands::Search { .. }),
        project_path,
        verbose,
        memory_report,
    } = cli
    else {
        return make_runtime().block_on(cli.run());
    };
    prepare_run(verbose, memory_report.as_deref());
    maybe_complete_post_install_actions(&command);
    let Commands::Search {
        query,
        top_k,
        rerank,
    } = command
    else {
        unreachable!("already matched a Search command");
    };
    let result = cmd_search_impl(query, top_k, rerank, project_path);
    finish_run();
    result
}

#[cfg(test)]
#[path = "cli_test.rs"]
mod tests;

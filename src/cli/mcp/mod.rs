// MCP (Model Context Protocol) JSON-RPC Server
//
// This module provides a pure Rust implementation of the MCP protocol
// for LeIndex, enabling AI assistant integration via JSON-RPC 2.0.
//
// # Example
//
// ```ignore
// use leindex::{LeIndex, mcp::McpServer};
//
// #[tokio::main]
// async fn main() -> anyhow::Result<()> {
//     // Create LeIndex instance
//     let leindex = LeIndex::new("/path/to/project")?;
//
//     // Create and run MCP server
//     let config = McpServerConfig::default();
//     let server = McpServer::new(config, leindex);
//     server.run().await?;
//
//     Ok(())
// }
// ```

/// Advisory per-project single-instance lock (D-3 memory-pressure).
pub mod lock;
/// Dispatch macro for `ToolHandler` enum and match-arm generation.
#[macro_use]
pub mod macros;
/// Grouped five-router public surface (`mode`/`action`-selected sub-tools).
pub mod grouped;
/// Request handlers for MCP tools.
pub mod handlers;
/// Shared helpers for MCP request processing.
pub mod helpers;
/// Index lifecycle and state management (`leindex_manage`).
pub mod manage_handler;
/// Beautiful output formatting for LeIndex tools.
pub mod output;
/// MCP protocol definitions and JSON-RPC types.
pub mod protocol;
/// Request budgets, timing metadata, and causal-path counters.
pub mod request_meta;
/// System-One gate (experimental; `system-one` feature).
#[cfg(feature = "system-one")]
pub mod system_one;
/// Response detail tiers (`l0` identity card, `l1` overview, `l2` full detail).
pub mod tier;

/// Call-site geometry for symbol_lookup callers (brief §6.2).
pub mod call_sites;
/// Handler for LeIndex \[Context\] — PDG-based context expansion.
pub mod context_handler;
/// Handler for LeIndex [Deep Analyze] — deep code analysis.
pub mod deep_analyze_handler;
/// Handler for LeIndex \[Diagnostics\] — project diagnostics.
pub mod diagnostics_handler;
/// Handler for LeIndex [Edit Apply] — atomic code modifications.
pub mod edit_apply_handler;
/// Multi-file atomic batch edits.
pub mod edit_batch;
/// Disk-persistent cache for edit previews.
pub mod edit_cache;
/// Handler for LeIndex [Edit Preview] — dry-run code changes.
pub mod edit_preview_handler;
/// Edit risk from real PDG/visibility/test signals.
pub mod edit_risk;
/// Post-edit syntax validation (`validate: "syntax"`).
pub mod edit_validate;
/// Handler for LeIndex [File Summary] — structured file analysis.
pub mod file_summary_handler;
/// Handler for LeIndex \[Find\] — index-accelerated text/symbol search.
pub mod find_handler;
/// Stable `next` continuation tokens shared by the list-returning tools (§6.8).
pub mod find_paging;
/// Apply side for LeIndex [Git] mutations (token binding, rails, guardrails).
pub mod git_apply;
pub mod git_apply_exec;
mod git_apply_staging;
#[cfg(test)]
mod git_apply_test_support;
mod git_apply_worktree;
/// Handler for LeIndex [Git Diff] — PDG-enriched diff.
pub mod git_diff_handler;
/// Handler for LeIndex [Git] — live git reads plus preview-gated mutations.
pub mod git_handler;
mod git_path_encoding;
/// The single revision/ref gate shared by every git operation.
pub mod git_ref;
/// Handler for LeIndex [Git Status] — PDG-aware git status.
pub mod git_status_handler;
/// Handler for LeIndex [Impact Analysis] — transitive dependency impact.
pub mod impact_analysis_handler;
/// Handler for LeIndex \[Index\] — project indexing.
pub mod index_handler;
/// Handler for LeIndex [Phase Analysis] — multi-phase analysis.
pub mod phase_handler;
/// Handler for LeIndex [Project Map] — annotated project tree.
pub mod project_map_handler;
/// Handler for LeIndex [Read File] — PDG-annotated file read.
pub mod read_file_handler;
/// Read-path engine: handles, elided reads, session read ledger (lane E).
pub mod read_paths;
/// Handler for LeIndex [Read Symbol] — targeted symbol source read.
pub mod read_symbol_handler;
/// Handler for LeIndex [Rename Symbol] — cross-file symbol rename.
pub mod rename_symbol_handler;
/// Handler for LeIndex \[Search\] — semantic code search.
pub mod search_handler;
/// Handler for LeIndex [Structural] — ast-grep AST-pattern search.
pub mod structural_handler;
/// Handler for LeIndex [Symbol Lookup] — full call graph lookup.
pub mod symbol_lookup_handler;
/// Test locator with exact run commands (brief §6.4).
pub mod tests_mode;
/// Construct and match usage sites (brief §6.3).
pub mod usages;
/// Handler for LeIndex \[Write\] — atomic file creation with PDG surfacing.
pub mod write_handler;

/// MCP server implementation.
pub mod server;
/// SSE streaming support for indexing progress.
pub mod sse;

pub use protocol::{
    JsonRpcError, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse,
    NotificationType, error_codes,
};
pub use server::{McpServer, McpServerConfig};

/// MCP server version
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

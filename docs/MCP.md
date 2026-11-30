# LeIndex MCP Server

## Overview

The Model Context Protocol (MCP) is an open standard for connecting AI assistants to external tools and data sources. LeIndex provides an MCP server that exposes its code indexing, search, and analysis capabilities to any MCP-compatible client.

### Why MCP?

- **Universal Integration**: Works with Claude Code, Cursor, and any MCP-compatible AI tool
- **Standardized Protocol**: JSON-RPC 2.0 based, well-documented, and extensible
- **Real-time Feedback**: SSE streaming for long-running operations like indexing
- **Type-safe**: Full JSON schema for all tool parameters and responses

---

## Starting the Server

### HTTP Server Mode

Start the MCP server for HTTP-based clients:

```bash
# Default: 127.0.0.1:3000
leindex serve

# Custom host and port
leindex serve --host 0.0.0.0 --port 8080

# Override port via environment variable
LEINDEX_PORT=8080 leindex serve
```

**Endpoints:**

| Endpoint | Method | Description |
|----------|--------|-------------|
| `/mcp` | POST | JSON-RPC 2.0 endpoint |
| `/mcp/tools/list` | GET | List available tools |
| `/mcp/index/stream` | POST | SSE streaming for indexing |
| `/health` | GET | Health check |

### Stdio Mode

For subprocess-based integration (Claude Code, etc.):

```bash
leindex mcp --stdio
```

This reads JSON-RPC from stdin and writes responses to stdout, with logs to stderr.

### Process model: one daemon, many tiny shims

`leindex mcp` does not normally run a server. It is a **shim**: a few
milliseconds of synchronous code (no async runtime, no config load) that connects
to the per-user `leindexd` and copies bytes both ways. Ten editors on the same
machine therefore share **one** loaded graph and search engine per project
instead of holding ten copies (about 150 MB each on a 700-file repository).

```
editor ──stdio──▶ leindex mcp (shim, ~2 MB) ──┐
editor ──stdio──▶ leindex mcp (shim)          ├─▶ $LEINDEX_HOME/run/leindexd.sock ─▶ leindexd
editor ──stdio──▶ leindex mcp (shim)          ┘   (one per user; lazy; idle-exits)
```

- **Start-up.** The first shim starts `leindexd` detached (`setsid`); any number
  of shims may race to do so. `leindexd` holds an exclusive `flock` on
  `run/leindexd.lock` for its whole life, so exactly one wins and the kernel
  releases the lock however the daemon dies (no stale-pid heuristics).
- **Preamble.** Each connection opens with one hello line (`{"leindex_hello":…}`)
  carrying the client's working directory; the daemon answers with one ack line.
  Both are consumed by the shim/daemon pair; the MCP client never sees them and
  the rest of the stream is byte-transparent.
- **Default project.** The daemon starts warming the client's project graph and
  search engine the moment it connects, and fills in `project_path` for tool
  calls that omit it — exactly what the inline server's default project did.
  A client started in `/` or your home directory gets no default.
- **Concurrency.** Tool calls on a connection run concurrently (up to 64), so a
  slow index never queues `ping` or the next call; responses keep the framing
  (newline or `Content-Length`) of the request. Idle connections are never
  dropped.
- **Lifetime.** The daemon exits after `--idle-timeout-secs` (default 900) with
  **no client attached**; an attached editor keeps it alive however quiet it is.
  Idle project engines are still evicted after `[mcp] engine_max_idle_secs`.
- **Upgrades.** A daemon whose version, wire version, or binary is older than
  the shim's is replaced when nothing else is attached; if other editors are
  attached the new shim runs a standalone server for that session instead.
- **Fallback.** No `leindexd` next to `leindex`, a spawn failure, or
  `LEINDEX_FEATURE_DAEMON_CLIENT=0` run the ordinary inline server, with the
  reason on stderr. `LEINDEXD_BIN` points the shim at a daemon binary elsewhere.
- **Security.** `run/` is mode 0700: only your user can connect.

### Server Lifecycle (idle exit & engine eviction)

Long-lived MCP servers can accumulate resident memory — each loaded project engine
holds its index in RSS. LeIndex self-manages this so idle servers release memory
instead of being swapped out. Configure in `leindex.toml`:

```toml
[mcp]
# Exit the server process after this many seconds with no requests.
# 0 = never (server lives until stdin EOF / socket close). Default: 1800.
idle_timeout_secs = 1800
# Unload a loaded project engine after this many seconds idle. It is reloaded
# transparently on the next tool call. 0 = keep loaded once touched. Default: 600.
engine_max_idle_secs = 600
# What to load in the background right after the client connects, for the default
# project when it is already indexed (an index is never built here):
#   "full"  the dependency graph, then the search engine  (default)
#   "graph" the dependency graph only
#   "off"   nothing; everything loads on first use
prewarm = "full"
```

**Pre-warm.** Loading a project's graph and search engine from disk is the only
slow part of a first tool call (about 0.2 s and 0.13 s on a 700-file repository;
the engine was 3 s before the loader was reworked and 0.75 s before the search
snapshot stored its token dictionary). A long-lived server therefore starts
loading the default project as soon as the client completes `initialize`, graph
first so graph-only tools never wait for the engine. The model's think-time hides
it: after a 1.5 s pause the first semantic search measured 29 ms. `find` needs no
hydration at all.

**Loading never freezes other calls.** The graph and engine are built on a
detached copy of the project and swapped in under the project lock for a few
microseconds, so a `read_file` or `git_status` sent while the search engine is
still loading answers immediately instead of queueing behind it. Concurrent calls
that need the same data share one build, and a build that raced a newly published
generation is discarded and redone on demand.

**Concurrency.** Requests are handled concurrently — `ping`, `tools/list` and
cheap calls are never queued behind a slow one — and responses are written by a
single dedicated writer, so a client that drains stdout slowly cannot stall the
runtime. A `tools/call` that panics still gets a JSON-RPC error reply, and the
server drains in-flight calls before exiting on stdin EOF.

**First-use indexing.** A tool call on a project that has no index starts (or
joins) the owned background index job and waits at most `LEINDEX_AUTO_INDEX_WAIT_MS`
(default 5000) before proceeding. A small project finishes inside the window and
the call returns real results; a large one returns immediately with the index still
building, index-dependent tools say so, and `leindex_manage action=index` polls the
job's progress. The one-shot CLI still indexes inline. Nothing ever holds a request
open for a whole cold index.

The `--mcp-idle-timeout-secs <N>` flag overrides `idle_timeout_secs` for a single
`leindex mcp` invocation (highest priority; `0` disables). MCP clients respawn the
server on the next tool call, so a self-exited server is not lost — it just stops
holding memory while idle. In-flight requests are never interrupted; idle checks
run only between requests.

---

## Tool Comparison vs Standard Tools

LeIndex tools are designed to **replace or supersede** standard Claude Code tools for
code navigation tasks. The table below shows the token efficiency advantage:

| Task | Standard Tools | Tokens | LeIndex call | Tokens | Savings |
|------|---------------|-------:|--------------|-------:|--------:|
| Understand a file | `Read` (full file) | ~2 000 | `leindex_explore` `mode=file_summary` | ~380 | **81%** |
| Find all callers | `Grep` + 3×`Read` | ~5 800 | `leindex_explore` `mode=symbol_lookup` | ~420 | **93%** |
| Navigate project | `Glob` + 5×`Read` | ~8 500 | `leindex_explore` `mode=project_map` | ~650 | **92%** |
| Find symbol uses | `Grep` | ~1 200 | `leindex_explore` `mode=find` | ~310 | **74%** |
| Read a function | `Read` (full file) | ~1 800 | `leindex_explore` `mode=read_symbol` | ~220 | **88%** |
| Preview a rename | N/A | ∞ | `leindex_edit` `action=preview` | ~280 | **New** |
| Cross-file rename | `Grep` + N×`Edit` | ~12 000 | `leindex_edit` `action=rename` | ~340 | **97%** |
| Change impact | N/A | ∞ | `leindex_analyze` `mode=impact` | ~260 | **New** |

> See [TOOL_SUPREMACY_BENCHMARKS.md](TOOL_SUPREMACY_BENCHMARKS.md) for detailed analysis.

**Correctness Notes (v1.5.0):**
- `leindex_file_summary` now reports `byte_range` (previously mislabeled as `line_range`)
- Exact/substring symbol search is now `leindex_find` (`target=symbols`), backed by the text index
- `leindex_symbol_lookup` and `leindex_impact_analysis` now honor the `depth` parameter for bounded traversal
- `leindex_rename_symbol` uses word-boundary-aware matching to prevent false-positive substring replacements
- `leindex_edit_apply` sorts byte-range changes in reverse order to prevent offset corruption in multi-change requests

---

## The Five Tools

`tools/list` advertises **five tools** instead of twenty. Each is a router: a
discriminator argument selects the operation ("branch") and every other argument
is forwarded unchanged to it. This roughly halves the tool-description overhead a
model pays on every session and removes the choice between near-synonyms.

| Tool | Selector | Branches |
|---|---|---|
| `leindex_explore` | `mode` | `search` (default), `find`, `structural`, `symbol_lookup`, `read_file`, `read_symbol`, `project_map`, `file_summary`, `context` |
| `leindex_analyze` | `mode` | `deep` (default), `impact`, `diagnostics`, `phase` |
| `leindex_edit` | `action` (**required**) | `preview`, `apply`, `rename`, `write` |
| `leindex_manage` | `action` | `index` (default), `state`, `projects`, `evict`, `lease`, `cleanup` |
| `leindex_git` | `action` | `status`, `diff`, `log`, `show`, `blame`, `branch`, `remote`, `add`, `commit`, `checkout`, `stash`, `tag`, `merge`, `rebase`, `push`, `reset`, `force` (mutations are plan-gated: bare call → plan + `preview_token`; re-send with the token to apply, `confirm:true` for add/commit/push) |

`leindex_edit` has no default on purpose: an ambiguous call must fail rather than
guess at a mutation. The read-only routers default to their most common branch,
so a call with no selector behaves like the old single tool.

```json
{ "name": "leindex_explore", "arguments": { "mode": "find", "pattern": "TODO", "limit": 20 } }
{ "name": "leindex_analyze", "arguments": { "mode": "phase", "phase": 3, "max_latency_ms": 60000 } }
{ "name": "leindex_git",     "arguments": { "action": "diff", "range": "HEAD~3..HEAD" } }
{ "name": "leindex_edit",    "arguments": { "action": "preview", "file_path": "src/a.rs", "old_text": "a", "new_text": "b" } }
{ "name": "leindex_manage",  "arguments": { "action": "index", "project_path": "/repo", "wait": false } }
```

**Conventions**

- `project_path` is accepted on every branch (omit it to use the server's project).
- `tier` is accepted on every branch: `l0` (a few-line identity card), `l1`
  (bounded overview, the default) or `l2` (the complete, untrimmed result as JSON).
- Selector spellings are forgiving: `mode`/`action` are interchangeable when the
  value names one of the router's branches, and a branch may be given by the old
  tool's name (`text_search`, `edit_apply`, `deep_analyze`, …).
- Errors that a model can fix (missing `action`, unknown branch, unknown tool) come
  back as `isError` results with a hint naming the closest valid choice — for
  example `Did you mean leindex_explore with mode="find"?`.
- Argument detail lives in the MCP resource **`leindex://tools/guide`** (every
  branch, its arguments, defaults and bounds); `leindex://docs/q` is a one-screen
  cheat sheet. `leindex tools inspect <tool>` prints the same from the CLI.

**Schemas.** By default `tools/list` returns one flat object per router (the union
of its branches' arguments, with a per-branch usage line in the selector's
description) because some LLM APIs reject a top-level `oneOf`. `leindex tools schema
<tool>` — and `LEINDEX_MCP_SCHEMA=oneof` for `tools/list` — return the
discriminated-union form (`oneOf` with `{"const": "<branch>"}` per branch and a
`discriminator`). Set `LEINDEX_MCP_LEGACY_TOOLS=1` to advertise the individual
tools as well.

### Compatibility

The individual tool names below remain callable (with dotted/dashed spellings such
as `leindex.edit-apply`), so existing configs, prompts and scripts keep working —
they are simply not advertised. `leindex_text_search` and `leindex_grep_symbols`
were folded into `leindex_find`; calls by those names are redirected to it
(`grep_symbols` with `target=auto`: symbol names first, then text). The grep
tool's semantic mode is gone; use `mode=search`.

| Old tool | Now |
|---|---|
| `leindex_search` | `leindex_explore` `mode=search` |
| `leindex_text_search`, `leindex_grep_symbols` | `leindex_explore` `mode=find` |
| `leindex_symbol_lookup`, `_read_file`, `_read_symbol`, `_project_map`, `_file_summary`, `_context` | `leindex_explore` `mode=…` |
| `leindex_deep_analyze`, `_impact_analysis`, `_diagnostics` | `leindex_analyze` `mode=deep` / `impact` / `diagnostics` |
| `leindex_phase_analysis`, `phase_analysis` | `leindex_analyze` `mode=phase` |
| `leindex_edit_preview`, `_edit_apply`, `_rename_symbol`, `_write` | `leindex_edit` `action=preview` / `apply` / `rename` / `write` |
| `leindex_index` | `leindex_manage` `action=index` |
| *(new)* | `leindex_manage` `action=state` / `projects` / `evict` / `lease` / `cleanup` |
| `leindex_git_status` | `leindex_git` `action=status` |
| `leindex_git_diff` | `leindex_git` `action=diff` |
| *(new)* | `leindex_git` `action=log` / `show` / `blame` / `branch` / `remote` / `add` / `commit` / `checkout` / `stash` / `tag` / `merge` / `rebase` / `push` / `reset` / `force` |

### `git_diff` (`leindex_git` `action=diff`)

A PDG-enriched diff: the working tree (default), the index (`staged=true`), one
commit against its parent (`ref="HEAD~1"`), or a range (`range="main..feature"`).
Compact by default: per-file status and line counts, long-hunk summaries
(`changes.long_hunks`: lines, start line, kind, enclosing `fn`), and — for
working-tree diffs — the **symbols whose bodies the changed hunks touch**, with
their callers and the files affected by the change (`enrich_pdg`). The full
unified patch appears on `include_patch: true` (bounded by `max_patch_chars`).
For historical refs and ranges the symbols are reported per changed file
(`symbol_mapping: "file"`), since the current graph describes the current tree.
Revision arguments cannot smuggle git options.

### `git_mutations` (`leindex_git` `action=add|commit|checkout|stash|tag|merge|rebase|push|reset|force`)

A bare mutating call never runs: it returns a **plan** — the exact argv, a
read-only probe of the current state, the bulk-add stage list (what will be
staged, post-exclusion), and a `preview_token` that binds the argv AND the
repository state (HEAD oid + index digest). Apply by re-sending the call with
that token; the executor rejects it if HEAD or the index moved since the plan.
`confirm: true` skips the plan for the safe subset only (`add`, `commit`,
`push` without force). Rails on the destructive shapes:

| Shape | Gate |
|---|---|
| force-push (`action=force`) | `force: true` **and** `confirm_text` equal to the string the plan printed (`force-push <target>`), plus the token |
| `reset --hard` | `hard: true` **and** the token |
| `clean -fd` / `clean -d` (`action=reset`, `target: "-fd"`) | `clean: true` **and** the token |
| branch deletion (`action=reset`, `target: "-d <branch>"`) | `delete: true` **and** the token |

Bulk adds exclude likely secrets (`.env*`, `*.pem`, `id_rsa*`, `*.key`,
`credentials*.json`, `*secret*`) and runtime artefacts (`.maestro/operations/*/lock`,
`selection.json`, `initializer.json`, `target/`, `node_modules/`, `*.log`)
discovered under directory paths; they are listed under `excluded` with a
warning. An explicit path or `allow_sensitive: true` stages them anyway.
`commit` accepts `paths` (a git **pathspec commit**: commits exactly those
working-tree paths and disregards contents staged for other paths — untracked
paths are not swept in) and `trailers` (git `--trailer`, one line each). The
commit result carries `<shorthash> <oneline>` and a files-changed count; `push`
returns the remote ref range (`50c8afc1..4b931c6b` shape) and the upstream
ahead/behind after the push. Every mutation runs with stdin closed,
`GIT_TERMINAL_PROMPT=0`, no editor/pager, and a 300 s timeout; failures (hook
rejections included) are surfaced verbatim, bounded, with a truncation count.

---

## Branch Reference

> The sections below document each branch's arguments under the tool name it had
> before the five-router surface; the names still work as direct calls, and each
> branch is reached as described above. **Tool names are underscore-form**
> (`leindex_edit_apply`, `leindex_read_file`): several MCP client implementations
> mishandle dots, so the canonical names dropped them, and historical
> dotted/dashed spellings (`leindex.edit-apply`) are accepted as aliases.


### `leindex_index`

Start or poll a registry-owned index job. The build parses source files, makes
the PDG and TF-IDF layers durable, and then actively publishes neural vectors
when the configured ONNX provider is available.
The default MCP call returns a job snapshot immediately so transport lifetime
cannot cancel an in-progress build.

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "project_path": {
      "type": "string",
      "description": "Absolute path to the project directory to index"
    },
    "force_reindex": {
      "type": "boolean",
      "description": "If true, re-index even if already indexed (default: false)",
      "default": false
    },
    "wait": {
      "type": "boolean",
      "description": "Wait for the owned job to finish instead of returning immediately (default: false)",
      "default": false
    }
  },
  "required": ["project_path"]
}
```

**Example Request:**

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "leindex_index",
    "arguments": {
      "project_path": "/home/user/my-project",
      "force_reindex": false,
      "wait": false
    }
  }
}
```

**Example Response:**

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "content": [
      {
        "type": "text",
        "text": "{\n  \"job_id\": \"7c8f2a1d-1\",\n  \"status\": \"running\",\n  \"phase\": \"parse\",\n  \"generation\": 0,\n  \"completed_units\": 42,\n  \"total_units\": 156,\n  \"published\": {\"pdg\": false, \"lexical\": false, \"neural\": false}\n}"
      }
    ],
    "isError": false
  }
}
```

Poll by calling `leindex_index` again with the same project and
`force_reindex: false`; the response is the existing job snapshot. Use
`wait: true` only when the caller intentionally wants to await `complete` or
`failed`. A failed attempt leaves the last published generation available and
reports `last_error`; it is never replaced by a detached, timed-out build.

**Engram counters.** The response also carries an `engram` object (also under
`leindex_analyze mode=diagnostics`), reporting the query phrase-book described in
[Engram](#engram-query-embedding-phrase-book) plus the index-time embed cache:

```json
"engram": {
  "enabled": true, "open": true, "root": "/home/user/.leindex/engram",
  "format_version": 1,
  "hits": 12, "memory_hits": 9, "misses": 3, "puts": 3, "evictions": 0, "corrupt_rows": 0,
  "entries": 41, "bytes": 168960, "max_entries": 20000, "max_bytes": 268435456,
  "embed_cache": { "hits": 0, "misses": 0 }
}
```

Counters are per process (for the daemon: since it started); `entries` and
`bytes` are read from disk. With the flag off, `enabled` is `false` and the
counters are zero.

---

### `leindex_search`

Search indexed code using semantic search. Returns the most relevant code snippets matching your query, ranked by composite score (semantic + text match + structural).

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "query": {
      "type": "string",
      "description": "Search query (e.g., 'authentication', 'database connection')"
    },
    "project_path": {
      "type": "string",
      "description": "Project directory (auto-indexes on first use; omit to use current project)"
    },
    "top_k": {
      "type": "integer",
      "description": "Maximum number of results to return (default: 10)",
      "default": 10,
      "minimum": 1,
      "maximum": 100
    },
    "offset": {
      "type": "integer",
      "description": "Skip the first N results for pagination (default: 0)",
      "default": 0,
      "minimum": 0
    }
  },
  "required": ["query"]
}
```

**Example Request:**

```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "method": "tools/call",
  "params": {
    "name": "leindex_search",
    "arguments": {
      "query": "authentication middleware",
      "top_k": 5
    }
  }
}
```

**Example Response:**

```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "result": {
    "content": [
      {
        "type": "text",
        "text": "[\n  {\n    \"node_id\": \"auth_middleware\",\n    \"file_path\": \"src/middleware/auth.rs\",\n    \"score\": 0.89,\n    \"snippet\": \"pub async fn auth_middleware(req: Request) -> Result<Request, Error> {\\n    let token = req.headers().get(\\\"Authorization\\\");\\n    ...\"\n  }\n]"
      }
    ],
    "isError": false
  }
}
```

---

### `leindex_deep_analyze`

Perform deep code analysis with context expansion. Uses semantic search combined with Program Dependence Graph traversal to provide comprehensive understanding of code behavior and data flow.

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "query": {
      "type": "string",
      "description": "Analysis query (e.g., 'How does authentication work?', 'Where is user data stored?')"
    },
    "project_path": {
      "type": "string",
      "description": "Project directory (auto-indexes on first use; omit to use current project)"
    },
    "token_budget": {
      "type": "integer",
      "description": "Maximum tokens for context expansion (default: 2000)",
      "default": 2000,
      "minimum": 100,
      "maximum": 100000
    }
  },
  "required": ["query"]
}
```

**Example Request:**

```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "method": "tools/call",
  "params": {
    "name": "leindex_deep_analyze",
    "arguments": {
      "query": "How does the error handling system work?",
      "token_budget": 4000
    }
  }
}
```

**Example Response:**

```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "result": {
    "content": [
      {
        "type": "text",
        "text": "{\n  \"primary_results\": [...],\n  \"expanded_context\": {\n    \"callers\": [...],\n    \"callees\": [...],\n    \"data_flow\": [...]\n  },\n  \"summary\": \"Error handling flows through the Result type pattern...\"\n}"
      }
    ],
    "isError": false
  }
}
```

---

### `leindex_context`

Expand context around a specific code node using Program Dependence Graph traversal. Shows callers, callees, data dependencies, and sibling nodes.

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "node_id": {
      "type": "string",
      "description": "Node ID to expand context around (short name like 'my_func' or full ID like 'file.py:Class.method')"
    },
    "project_path": {
      "type": "string",
      "description": "Project directory (auto-indexes on first use; omit to use current project)"
    },
    "token_budget": {
      "type": "integer",
      "description": "Maximum tokens for context (default: 2000)",
      "default": 2000,
      "minimum": 100,
      "maximum": 100000
    }
  },
  "required": ["node_id"]
}
```

**Example Request:**

```json
{
  "jsonrpc": "2.0",
  "id": 4,
  "method": "tools/call",
  "params": {
    "name": "leindex_context",
    "arguments": {
      "node_id": "handle_request",
      "token_budget": 3000
    }
  }
}
```

**Example Response:**

```json
{
  "jsonrpc": "2.0",
  "id": 4,
  "result": {
    "content": [
      {
        "type": "text",
        "text": "{\n  \"node\": {\"id\": \"handle_request\", \"kind\": \"function\", ...},\n  \"callers\": [{\"id\": \"main\", \"file\": \"src/main.rs\"}],\n  \"callees\": [{\"id\": \"parse_headers\", \"file\": \"src/http.rs\"}],\n  \"related_symbols\": [...]\n}"
      }
    ],
    "isError": false
  }
}
```

---

### `leindex_diagnostics`

Get diagnostic information about the indexed project, including memory usage, index statistics, and system health.

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "project_path": {
      "type": "string",
      "description": "Project directory (omit to use current project)"
    }
  },
  "required": []
}
```

**Example Request:**

```json
{
  "jsonrpc": "2.0",
  "id": 5,
  "method": "tools/call",
  "params": {
    "name": "leindex_diagnostics",
    "arguments": {}
  }
}
```

**Example Response:**

```json
{
  "jsonrpc": "2.0",
  "id": 5,
  "result": {
    "content": [
      {
        "type": "text",
        "text": "{\n  \"project_path\": \"/home/user/my-project\",\n  \"indexed\": true,\n  \"files_count\": 156,\n  \"nodes_count\": 2847,\n  \"edges_count\": 3291,\n  \"memory_usage_mb\": 24.5,\n  \"index_age_seconds\": 3600\n}"
      }
    ],
    "isError": false
  }
}
```

---

### `leindex_phase_analysis`

Run additive 5-phase analysis with freshness-aware incremental execution. Defaults to all 5 phases when `phase` is omitted.

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "phase": {
      "oneOf": [
        { "type": "integer", "minimum": 1, "maximum": 5 },
        { "type": "string", "enum": ["all", "1", "2", "3", "4", "5"] }
      ],
      "default": "all"
    },
    "mode": {
      "type": "string",
      "enum": ["ultra", "balanced", "verbose"],
      "default": "balanced"
    },
    "path": {
      "type": "string"
    },
    "max_files": {
      "type": "integer",
      "default": 2000
    },
    "max_focus_files": {
      "type": "integer",
      "default": 20
    },
    "top_n": {
      "type": "integer",
      "default": 10
    },
    "max_chars": {
      "type": "integer",
      "default": 12000
    },
    "include_docs": {
      "type": "boolean",
      "default": false
    },
    "docs_mode": {
      "type": "string",
      "enum": ["off", "markdown", "text", "all"],
      "default": "off"
    }
  },
  "required": []
}
```

**Example Request (Single Phase):**

```json
{
  "jsonrpc": "2.0",
  "id": 6,
  "method": "tools/call",
  "params": {
    "name": "leindex_phase_analysis",
    "arguments": {
      "phase": 1,
      "mode": "balanced",
      "path": "/home/user/my-project/src"
    }
  }
}
```

**Example Request (All Phases):**

```json
{
  "jsonrpc": "2.0",
  "id": 7,
  "method": "tools/call",
  "params": {
    "name": "leindex_phase_analysis",
    "arguments": {
      "phase": "all",
      "mode": "verbose",
      "include_docs": true,
      "docs_mode": "markdown"
    }
  }
}
```

**Example Response:**

```json
{
  "jsonrpc": "2.0",
  "id": 6,
  "result": {
    "content": [
      {
        "type": "text",
        "text": "{\n  \"executed_phases\": [1, 2, 3, 4, 5],\n  \"phase_1\": {\"files_scanned\": 156, \"hotspots\": [...]},\n  \"phase_2\": {\"symbol_count\": 2847, \"top_symbols\": [...]},\n  ...\n}"
      }
    ],
    "isError": false
  }
}
```

---

### `phase_analysis` (Alias)

Compatibility alias for `leindex_phase_analysis`. Identical functionality with shorter name.

---

## Phase C Tools — Read/Grep/Glob Replacements

These tools provide **structural awareness** and **cross-file dependency information**
that standard tools cannot provide. Each tool's response is self-contained — no
follow-up `Read` calls needed.

### `leindex_file_summary`

Structural analysis of a file: all symbols, signatures, complexity scores,
cross-file deps/dependents, and module role. **5-10x more token efficient than Read.**

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "file_path": { "type": "string", "description": "Absolute path to the file" },
    "project_path": { "type": "string", "description": "Project directory (auto-indexes on first use)" },
    "token_budget": { "type": "integer", "default": 1000 },
    "include_source": { "type": "boolean", "default": false },
    "focus_symbol": { "type": "string" }
  },
  "required": ["file_path"]
}
```

**Example:**

```json
{
  "jsonrpc": "2.0", "id": 10, "method": "tools/call",
  "params": {
    "name": "leindex_file_summary",
    "arguments": { "file_path": "/project/src/auth.rs", "token_budget": 800 }
  }
}
```

**Response includes:** `file_path`, `language`, `line_count`, `symbols` (name, type, line_range, complexity, dependencies, dependents), `module_role`.

---

### `leindex_symbol_lookup`

Look up a symbol and get its full structural context: definition, signature, callers,
callees, data dependencies, and impact radius. **Replaces Grep + multiple Read calls.**

Supports both single symbol and batch mode (up to 20 symbols per call).

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "symbol": { "type": "string", "description": "Symbol name to look up (single symbol)" },
    "symbols": { "type": "array", "items": { "type": "string" }, "description": "Batch mode: look up multiple symbols in one call (max 20)" },
    "project_path": { "type": "string", "description": "Project directory (auto-indexes on first use)" },
    "kind": { "type": "string", "enum": ["relations", "construct", "match", "tests"], "default": "relations" },
    "token_budget": { "type": "integer", "default": 1500 },
    "include_source": { "type": "boolean", "default": false },
    "include_callers": { "type": "boolean", "default": true },
    "include_callees": { "type": "boolean", "default": true },
    "depth": { "type": "integer", "default": 2, "minimum": 1, "maximum": 5 }
  },
  "required": []
}
```

> **Note:** Provide either `symbol` (single) or `symbols` (batch), not both. The `required` array is empty because either field satisfies the requirement.

Use `kind: "construct"` or `kind: "match"` for syntax-based usage sites in
Rust, Python, TypeScript, and JavaScript. The scan considers up to 4,000 eligible
files of at most 1 MiB each, retains at most 500 sites, and cooperatively checks
the request deadline. If the search is incomplete, `sites_scan_incomplete_reasons`
identifies the cause(s): `deadline`, `file_cap`, `site_cap`, `file_too_large`,
`walk_error`, `read_error`, or `parse_error`. A response that drops retained sites
only to fit its output budget sets `sites_truncated` without marking the scan
incomplete. An incomplete result is not evidence that no other sites exist.

**Example (single):**

```json
{
  "jsonrpc": "2.0", "id": 11, "method": "tools/call",
  "params": {
    "name": "leindex_symbol_lookup",
    "arguments": { "symbol": "handle_request", "include_callers": true }
  }
}
```

**Example (batch):**

```json
{
  "jsonrpc": "2.0", "id": 12, "method": "tools/call",
  "params": {
    "name": "leindex_symbol_lookup",
    "arguments": {
      "symbols": ["handle_request", "authenticate", "StorageEngine"],
      "include_callers": true,
      "token_budget": 4000
    }
  }
}
```

**Response includes:** `symbol`, `file`, `byte_range`, `type`, `complexity`, `callers`, `callees`, `impact_radius`. Batch mode wraps results in `{ "batch": true, "count": N, "results": [...] }`.

---

### `leindex_project_map`

Annotated project structure map: files, directories, symbol counts, complexity
hotspots, and inter-module dependency arrows. **Replaces Glob + directory reads.**

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "path": { "type": "string", "description": "Subdirectory to scope to (default: project root)" },
    "project_path": { "type": "string", "description": "Project directory (auto-indexes on first use)" },
    "depth": { "type": "integer", "default": 3, "minimum": 1, "maximum": 10 },
    "token_budget": { "type": "integer", "default": 2000 },
    "sort_by": { "type": "string", "enum": ["complexity", "name", "dependencies", "size"], "default": "complexity" },
    "include_symbols": { "type": "boolean", "default": false },
    "offset": { "type": "integer", "default": 0, "description": "Skip the first N files for pagination" },
    "limit": { "type": "integer", "description": "Maximum number of files to return" }
  }
}
```

**Example:**

```json
{
  "jsonrpc": "2.0", "id": 12, "method": "tools/call",
  "params": {
    "name": "leindex_project_map",
    "arguments": { "depth": 3, "sort_by": "complexity" }
  }
}
```

**Response includes:** Nested directory/file tree with `symbol_count`, `complexity`, `language`, `dependencies_out`, `dependencies_in` per file.

---

### `leindex_find` (`leindex_explore` `mode=find`)

Exact search — literal text, regular expressions, and symbol *definitions by name*
— across the project **and any other path on the machine**. It replaces the former
`grep_symbols` and `text_search` tools (their names and the `grep` / `text` modes
still resolve here).

How it works, and why it is fast and always correct:

- **Indexed roots** use a memory-mapped trigram index (the technique behind Zoekt
  and Google Code Search), built right after each index run. The query is reduced
  to the trigrams a matching file must contain, so a search reads only the few
  candidate files: about **1 ms** engine time on a 700-file repository (a full
  live scan of the same tree is about 10 ms).
- **Results are never stale.** The index only decides *which files to read*; every
  hit comes from the file on disk right now. Files edited or added since the index
  was built are detected by size/mtime and scanned directly; files the tool itself
  edits are picked up immediately.
- **Anything outside an index is searched live** — a parallel, gitignore-aware
  scan with no setup, no indexing and no side effects. Pass `paths` to search
  directories or files anywhere on disk (`"paths": ["/etc/nginx", "~/notes"]`).
- **Hits carry their enclosing symbol** for indexed files, read from the index
  itself (no PDG load), and are grouped by file and symbol to keep the output small.
- **Unbounded but paged.** `limit` (default 50, `0` = no limit) and `offset` page a
  deterministic order (root, path, line); `next_offset` is returned while
  `has_more` is true. `timeout_ms` (default 20 s) returns partial results rather
  than hanging.

**Parameters:**

| Argument | Default | Meaning |
|---|---|---|
| `pattern` (required) | — | Text to find; a regex when `regex=true` |
| `target` | `text` | `text` (matching lines), `symbols` (definitions whose name matches, exact names first), `auto` (symbols, else text) |
| `regex` | `false` | Treat `pattern` as a regular expression |
| `case` | `smart` | `smart` (ignore case unless the pattern has an uppercase letter), `sensitive`, `insensitive` |
| `word` | `false` | Whole-word matches only |
| `paths` | project | Extra files/directories anywhere on disk (no index needed) |
| `scope` | — | Restrict to a project-relative directory or file |
| `include_globs`, `exclude_globs` | — | e.g. `["*.rs"]`, `["vendor/", "*_test.rs"]` |
| `output` | `matches` | `matches`, `files` (paths + counts), `count` (totals only), `symbols` (enclosing symbols ranked by hits) |
| `kind` | — | With `target=symbols`: `function`, `class`, `struct`, … |
| `context_lines` | `0` | Lines of context (max 10) |
| `limit` / `offset` | `50` / `0` | Paging; `limit=0` = ceiling (10000); both clamped to 10000; the result stream ends at 10,000 hits — a page reaching it sets `truncated_by_ceiling` and `has_more=false` instead of a repeating `next_offset` (all output modes, including `target=symbols`, whose pages also set `truncated_by_ceiling` and carry the same ceiling sentence in `note`; a zero-hit page likewise ends the stream) |
| `per_file_cap` | `20` | Hits shown per file; matches past the cap stay counted but appear on no page; `0` = no cap |
| `max_line_chars` | `200` | Long lines are windowed around the match |
| `timeout_ms` | `20000` | Time budget; `0` = none |

**Example:**

```json
{
  "jsonrpc": "2.0", "id": 13, "method": "tools/call",
  "params": {
    "name": "leindex_explore",
    "arguments": { "mode": "find", "pattern": "handle_tool_call", "context_lines": 1, "limit": 20 }
  }
}
```

**Response (rendered):**

```text
27 match(es) in 7 file(s) for "handle_tool_call" · 8ms · indexed
src/cli/mcp/server.rs
 handle_tool_call (function)
  976: pub async fn handle_tool_call(
 json_rpc_handler (function)
  950:             handle_tool_call_timed(&state, handlers, &json_req, transport_started, advisory).await
… more results: offset=20
```

Set `LEINDEX_FIND_THREADS` to change the scan worker count (default `min(4, cores)`).

---

### `leindex_read_symbol`

Read the source code of a specific symbol with its doc comment and dependency
signatures. **Reads exactly what you need — supersedes targeted Read.**

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "symbol": { "type": "string", "description": "Symbol to read source for" },
    "file_path": { "type": "string", "description": "Disambiguate when symbol exists in multiple files" },
    "project_path": { "type": "string", "description": "Project directory (auto-indexes on first use)" },
    "include_dependencies": { "type": "boolean", "default": true },
    "token_budget": { "type": "integer", "default": 2000 }
  },
  "required": ["symbol"]
}
```

**Example:**

```json
{
  "jsonrpc": "2.0", "id": 14, "method": "tools/call",
  "params": {
    "name": "leindex_read_symbol",
    "arguments": { "symbol": "IndexHandler", "include_dependencies": true }
  }
}
```

**Response includes:** `symbol`, `file`, `source` (exact byte-range content), `doc_comment`, `dependency_signatures`.

---

## Phase D Tools — Context-Aware Editing

These tools provide **safe, impact-aware code editing** with no equivalent in standard
Claude Code tools. Always preview before applying.

### `leindex_edit_preview`

Preview a code edit: unified diff, affected symbols/files, breaking changes, and risk
level — all before touching the filesystem. **No equivalent in standard tools.**

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "file_path": { "type": "string", "description": "Absolute path to the file to edit" },
    "changes": {
      "type": "array",
      "description": "List of changes. Each has 'type' (replace_text/rename_symbol) and type-specific fields.",
      "items": { "type": "object" }
    }
  },
  "required": ["file_path", "changes"]
}
```

**Change types:**
- `replace_text`: `{ "type": "replace_text", "old_text": "...", "new_text": "...", "start_byte": 100, "end_byte": 150 }`
- `rename_symbol`: `{ "type": "rename_symbol", "old_name": "OldName", "new_name": "NewName" }`

**Example:**

```json
{
  "jsonrpc": "2.0", "id": 15, "method": "tools/call",
  "params": {
    "name": "leindex_edit_preview",
    "arguments": {
      "file_path": "/project/src/auth.rs",
      "changes": [{ "type": "rename_symbol", "old_name": "authenticate", "new_name": "verify_identity" }]
    }
  }
}
```

**Response includes:** `diff` (unified diff), `affected_symbols`, `affected_files`, `breaking_changes`, `risk_level` (low/medium/high), `change_count`.

---

### `leindex_edit_apply`

Apply code edits to files. Use `dry_run=true` to get a preview without modifying files.
**Always run `leindex_edit_preview` first.**

**Parameters:** Same as `leindex_edit_preview` plus:
- `dry_run` (boolean, default `false`): If true, return preview without modifying files.

**Example:**

```json
{
  "jsonrpc": "2.0", "id": 16, "method": "tools/call",
  "params": {
    "name": "leindex_edit_apply",
    "arguments": {
      "file_path": "/project/src/auth.rs",
      "changes": [{ "type": "replace_text", "old_text": "foo", "new_text": "bar" }],
      "dry_run": false
    }
  }
}
```

**Response includes:** `success`, `changes_applied`, `files_modified`.

---

### `leindex_rename_symbol`

Rename a symbol across all files using PDG to find all reference sites. Generates a
unified multi-file diff. **Replaces manual Grep + multi-file Edit.**

> **Note:** Rename matching uses word-boundary detection. Renaming `get` will not affect `get_user` or `widget`.

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "old_name": { "type": "string", "description": "Current symbol name" },
    "new_name": { "type": "string", "description": "New symbol name" },
    "scope": { "type": "string", "description": "Limit rename to a file or directory path" },
    "preview_only": { "type": "boolean", "default": true, "description": "Return diff without applying (safety default)" }
  },
  "required": ["old_name", "new_name"]
}
```

**Example:**

```json
{
  "jsonrpc": "2.0", "id": 17, "method": "tools/call",
  "params": {
    "name": "leindex_rename_symbol",
    "arguments": { "old_name": "UserData", "new_name": "UserProfile", "preview_only": true }
  }
}
```

**Response includes:** `old_name`, `new_name`, `files_affected`, `preview_only`, `diffs` (per-file), `applied`.

---

### `leindex_impact_analysis`

Analyze the transitive impact of changing a symbol: all affected symbols/files at each
dependency depth level with a risk assessment. **No equivalent in standard tools.**

**Parameters:**

```json
{
  "type": "object",
  "properties": {
    "symbol": { "type": "string", "description": "Symbol to analyze impact for" },
    "change_type": {
      "type": "string",
      "enum": ["modify", "remove", "rename", "change_signature"],
      "default": "modify"
    },
    "depth": { "type": "integer", "default": 3, "minimum": 1, "maximum": 5 }
  },
  "required": ["symbol"]
}
```

**Example:**

```json
{
  "jsonrpc": "2.0", "id": 18, "method": "tools/call",
  "params": {
    "name": "leindex_impact_analysis",
    "arguments": { "symbol": "StorageEngine", "change_type": "change_signature", "depth": 3 }
  }
}
```

**Response includes:** `symbol`, `file`, `change_type`, `direct_callers`, `transitive_affected_symbols`, `transitive_affected_files`, `risk_level` (low/medium/high), `summary`.

---

## SSE Streaming

For long-running indexing operations, use the SSE endpoint for real-time progress:

**Request:**

```bash
curl -N -X POST http://localhost:3000/mcp/index/stream \
  -H "Content-Type: application/json" \
  -d '{"project_path": "/home/user/my-project", "force_reindex": true}'
```

**Event Stream:**

```
event: message
data: {"type":"progress","stage":"starting","current":0,"total":0,"message":"Starting indexing for: /home/user/my-project","timestamp_ms":1707800000000}

event: message
data: {"type":"progress","stage":"collecting","current":0,"total":0,"message":"Collecting source files...","timestamp_ms":1707800000100}

event: message
data: {"type":"progress","stage":"parsing","current":50,"total":156,"message":"Parsing files...","timestamp_ms":1707800005000}

event: message
data: {"type":"complete","stage":"indexing","current":0,"total":0,"message":"Done: 156 files","timestamp_ms":1707800010000}
```

**Progress Event Schema:**

```json
{
  "type": "object",
  "properties": {
    "type": {
      "type": "string",
      "enum": ["progress", "complete", "error"]
    },
    "stage": { "type": "string" },
    "current": { "type": "integer" },
    "total": { "type": "integer" },
    "message": { "type": "string" },
    "timestamp_ms": { "type": "integer" }
  }
}
```

---

## Integration Guides

The optional System-One gate is built by default (`system-one` is in the `full` feature set) but stays dormant until armed.
Set `LEINDEX_FEATURE_SYSTEM_ONE=1` in the MCP server's environment (the client's
`env` object for stdio, or the HTTP server's environment), then add this to
`$LEINDEX_HOME/config/leindex.toml` (default `~/.leindex/config/leindex.toml`):

```toml
[system_one]
mode = "shadow" # observe decisions first; use "enforce" to apply them
provider = "openai"
base_url = "https://api.openai.com/v1"
model = "gpt-4.1-mini"
api_key_env = "SYSTEM_ONE_API_KEY" # environment variable NAME, never the key
timeout_ms = 10000
top_n = 5
```

Set `SYSTEM_ONE_API_KEY` through your server's secret environment, not in this
file or a committed MCP config. For a local service, use `provider = "laya"`
with its HTTP base URL and served model, and omit `api_key_env`. Keep
`mode = "off"` (the default) to disable the gate; `leindex setup --system-one`
opens the terminal wizard.


### Claude Code

**Recommended: stdio transport** (most reliable, subprocess-based):

Add to `~/.claude/settings.json` (global) or project-local `.claude/settings.json`:

```json
{
  "mcpServers": {
    "leindex": {
      "command": "leindex",
      "args": ["mcp", "--stdio"],
      "type": "stdio"
    }
  }
}
```

**Note:** The `--stdio` flag is the recommended transport. It launches `leindex` as a
subprocess, reads JSON-RPC from stdin, and writes responses to stdout. Each response is
a single line of JSON (no double-newlines), which is required for the MCP protocol.

**HTTP transport** (alternative, requires running `leindex serve` separately):

```json
{
  "mcpServers": {
    "leindex": {
      "url": "http://localhost:3000/mcp",
      "type": "http"
    }
  }
}
```

**Project-specific override** (`.claude/settings.local.json`):

```json
{
  "mcpServers": {
    "leindex": {
      "command": "leindex",
      "args": ["mcp", "--stdio"],
      "type": "stdio",
      "cwd": "/path/to/your/project"
    }
  }
}
```

Optional LeIndex guidance pack:
- Shared skill: `integrations/skills/leindex-code-intelligence/`
- Reminder hook: `integrations/claude-code/hooks/use-leindex-instead.py`
- Example merged settings: `integrations/claude-code/settings.example.json`

Other agent guidance:
- Codex can install the same shared skill into `~/.codex/skills/leindex-code-intelligence/`
- Gemini CLI, Amp, OpenCode, Qwen, and iFlow can reuse the shared skill text as project rules
- See [`docs/AGENT_GUIDANCE.md`](AGENT_GUIDANCE.md) for install details

### Cursor

Add to your Cursor MCP configuration:

```json
{
  "mcpServers": {
    "leindex": {
      "command": "leindex",
      "args": ["mcp", "--stdio"]
    }
  }
}
```

### Generic MCP Client

**Python Example:**

```python
import json
import subprocess

def call_leindex_tool(tool_name, arguments):
    request = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": tool_name,
            "arguments": arguments
        }
    }

    proc = subprocess.Popen(
        ["leindex", "mcp", "--stdio"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL
    )

    stdout, _ = proc.communicate(json.dumps(request).encode())
    return json.loads(stdout)

# Index a project
result = call_leindex_tool("leindex_index", {
    "project_path": "/home/user/my-project"
})
print(result)

# Search
result = call_leindex_tool("leindex_search", {
    "query": "error handling",
    "top_k": 5
})
print(result)
```

**HTTP Client Example:**

```python
import requests

def call_tool_http(url, tool_name, arguments):
    request = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": tool_name,
            "arguments": arguments
        }
    }
    response = requests.post(f"{url}/mcp", json=request)
    return response.json()

result = call_tool_http("http://localhost:3000", "leindex_search", {
    "query": "authentication"
})
print(result)
```

---

## Advanced Usage Patterns

### Multi-Project Workflow

Every tool accepts an optional `project_path` parameter. The server automatically
switches context and auto-indexes on first use, so you can work across multiple
codebases without manually calling `leindex_index`:

```json
// Query project A
{ "name": "leindex_search", "arguments": { "project_path": "/home/user/project-a", "query": "auth" } }

// Switch to project B — auto-indexes transparently
{ "name": "leindex_search", "arguments": { "project_path": "/home/user/project-b", "query": "auth" } }

// Omit project_path to stay on the last-used project
{ "name": "leindex_search", "arguments": { "query": "database" } }
```

### Deep Analyze vs Phase Analysis — When to Use Each

| Scenario | Best Tool | Why |
|----------|-----------|-----|
| "How does auth work?" | `leindex_deep_analyze` | Follows PDG edges from search results to callers/callees/data flow |
| "Give me a project overview" | `leindex_phase_analysis` (all phases) | Runs 5 additive phases: file scan, symbol extraction, hotspot detection, dependency analysis, and risk assessment |
| "Analyze this one file deeply" | `leindex_phase_analysis` with `path` | Single-file deep dive with per-symbol PDG data (signatures, callers, cross-file deps) |
| "What calls this function?" | `leindex_symbol_lookup` | Direct caller/callee graph with impact radius |
| "Show me the architecture" | `leindex_project_map` | Annotated directory tree with complexity hotspots and dependency arrows |

**`leindex_deep_analyze` — Best for questions about behavior:**

```json
{
  "name": "leindex_deep_analyze",
  "arguments": {
    "query": "How does the error handling system propagate errors to the user?",
    "token_budget": 6000
  }
}
```

The tool finds relevant symbols via semantic search, then traverses the PDG to expand
context: callers, callees, data flow, and related symbols. Higher `token_budget` values
include more transitive context. Use 2000 for focused results, 6000-8000 for comprehensive
understanding.

**`leindex_phase_analysis` — Best for structural understanding:**

```json
// Full project analysis (all 5 phases)
{
  "name": "leindex_phase_analysis",
  "arguments": {
    "mode": "verbose",
    "include_docs": true,
    "docs_mode": "markdown"
  }
}

// Single file deep dive (returns per-symbol PDG data)
{
  "name": "leindex_phase_analysis",
  "arguments": {
    "path": "/project/src/auth/middleware.rs",
    "phase": "all",
    "mode": "verbose"
  }
}

// Phase 1 only: quick file scan + hotspot detection
{
  "name": "leindex_phase_analysis",
  "arguments": {
    "phase": 1,
    "mode": "ultra",
    "max_files": 500
  }
}
```

**Phase breakdown:**
1. **Phase 1 — File Scan**: Directory structure, file sizes, language distribution, hotspot detection
2. **Phase 2 — Symbol Extraction**: All symbols with signatures, complexity, and type classification
3. **Phase 3 — Dependency Analysis**: Import/call graphs, module coupling, circular dependency detection
4. **Phase 4 — Hotspot Analysis**: Complexity hotspots, most-referenced symbols, risk areas
5. **Phase 5 — Summary Report**: Architecture overview, key findings, recommendations

When `path` points to a single file, the response includes a `file_symbols` array
with per-symbol data: `signature`, `line_start`/`line_end`, `complexity`,
`caller_count`, `dependency_count`, and `cross_file_deps`.

### Batch Symbol Lookup

Look up multiple symbols in a single call (max 20). The token budget is divided evenly
across all symbols:

```json
{
  "name": "leindex_symbol_lookup",
  "arguments": {
    "symbols": ["handle_request", "authenticate", "StorageEngine", "parse_config"],
    "include_callers": true,
    "include_callees": true,
    "token_budget": 4000
  }
}
```

Response:
```json
{
  "batch": true,
  "count": 4,
  "results": [
    { "symbol": "handle_request", "file": "src/server.rs", "callers": [...], ... },
    { "symbol": "authenticate", "file": "src/auth.rs", "callers": [...], ... },
    ...
  ]
}
```

> **Design Note: `symbol` vs `symbols[]`** — The `leindex_symbol_lookup` tool accepts
> both `symbol` (string) for single lookups and `symbols` (array) for batch lookups.
> This dual interface is intentional: LLMs naturally use `symbol` for single lookups
> (the common case), while `symbols[]` enables efficient batch operations that reduce
> round trips. Providing `symbols` with a single element is equivalent to using `symbol`.
> If both are provided, `symbols[]` takes precedence.

### Pagination

Tools with large result sets support `offset` and `limit` parameters for pagination:

```json
// First page: 20 results
{ "name": "leindex_search", "arguments": { "query": "handler", "top_k": 20, "offset": 0 } }

// Second page: next 20 results
{ "name": "leindex_search", "arguments": { "query": "handler", "top_k": 20, "offset": 20 } }

// Project map with pagination
{ "name": "leindex_project_map", "arguments": { "offset": 0, "limit": 50 } }

// Grep symbols with pagination
{ "name": "leindex_explore", "arguments": { "mode": "find", "pattern": "auth", "limit": 10, "offset": 0 } }
```

Paginated responses include `offset`, `count`, and `has_more` fields.

### Safe Rename Workflow

The recommended workflow for cross-file renames is preview-first:

```bash
# Step 1: Preview the rename (default: preview_only=true)
leindex_rename_symbol { "old_name": "UserData", "new_name": "UserProfile" }

# Step 2: Review the diff, then apply
leindex_rename_symbol { "old_name": "UserData", "new_name": "UserProfile", "preview_only": false }

# Optional: Scope rename to a subdirectory
leindex_rename_symbol { "old_name": "UserData", "new_name": "UserProfile", "scope": "src/models/" }
```

Rename uses word-boundary detection: renaming `get` will NOT affect `get_user` or `widget`.

### Impact Analysis Before Refactoring

Before changing a function signature or removing a symbol, check transitive impact:

```json
{
  "name": "leindex_impact_analysis",
  "arguments": {
    "symbol": "StorageEngine",
    "change_type": "change_signature",
    "depth": 3
  }
}
```

Response includes `direct_callers`, `transitive_affected_symbols`,
`transitive_affected_files`, `risk_level` (low/medium/high), and a human-readable
`summary`. The `depth` parameter controls how many levels of transitive dependencies
to follow (1-5).

### Edit Preview + Apply Workflow

Always preview before applying edits:

```json
// Step 1: Preview
{
  "name": "leindex_edit_preview",
  "arguments": {
    "file_path": "/project/src/auth.rs",
    "changes": [
      { "type": "rename_symbol", "old_name": "authenticate", "new_name": "verify_identity" },
      { "type": "replace_text", "old_text": "pub fn old_helper", "new_text": "pub fn new_helper" }
    ]
  }
}

// Step 2: Review the diff, affected symbols, and risk level

// Step 3: Apply (or use dry_run=true for another preview)
{
  "name": "leindex_edit_apply",
  "arguments": {
    "file_path": "/project/src/auth.rs",
    "changes": [
      { "type": "rename_symbol", "old_name": "authenticate", "new_name": "verify_identity" }
    ],
    "dry_run": false
  }
}
```

### Boolean Parameter Flexibility

All boolean parameters accept multiple formats for LLM compatibility:
- Native JSON: `true`, `false`
- String: `"true"`, `"false"`, `"yes"`, `"no"`, `"1"`, `"0"`
- Numeric: `1`, `0`

```json
// All equivalent:
{ "force_reindex": true }
{ "force_reindex": "true" }
{ "force_reindex": "yes" }
{ "force_reindex": 1 }
```

### Incremental Indexing

LeIndex uses BLAKE3 file hashes for incremental indexing. On subsequent calls to
`leindex_index`, only changed, new, or deleted files are re-processed:

```json
// First call: full index (3-5 seconds for ~500 files)
{ "name": "leindex_index", "arguments": { "project_path": "/project" } }

// After editing 2 files: only those 2 files are re-parsed (~50ms)
{ "name": "leindex_index", "arguments": { "project_path": "/project" } }

// Force full re-index (useful after git checkout, branch switch, etc.)
{ "name": "leindex_index", "arguments": { "project_path": "/project", "force_reindex": true } }
```

### Scoring Methodology

Search results use one node-level corpus and expose the signals used for the
route. Exact identifier/text queries use lexical TF-IDF and exact ranking;
semantic queries actively use TF-IDF plus neural similarity when the hybrid
provider is configured; context, impact, and deep analysis add PDG traversal
over those same nodes. TF-IDF and applicable PDG enrichment are core result
data and are never cancelled by a wall-clock deadline. A cold neural worker is
awaited through its lifecycle; terminal provider failure preserves the core
result. The response metadata reports `tfidf_status`, `pdg_status`, and
`neural_status`.

### Project Configuration

Create a `.leindex/config.toml` in your project root to customize indexing behavior:

```toml
[exclusions]
directory_patterns = [".git", "node_modules", "target", "dist", "build", "out"]
file_patterns = ["*.min.js", "*.min.css", "*.pb.go", "*.generated.rs"]
path_patterns = ["*/target/*", "*/node_modules/*"]

[extensions]
enabled = ["rs", "py", "js", "ts", "tsx", "jsx", "go", "java", "cpp", "c", "h", "rb", "php"]

[analysis]
max_files = 5000
```

See [PROJECT_CONFIG_OVERRIDES.md](PROJECT_CONFIG_OVERRIDES.md) for full configuration reference.

### Supported Languages

LeIndex supports 17+ languages with full tree-sitter parsing:

| Language | Extensions | Status |
|----------|-----------|--------|
| Rust | `.rs` | Full support |
| Python | `.py` | Full support |
| JavaScript | `.js`, `.jsx`, `.mjs`, `.cjs` | Full support |
| TypeScript | `.ts`, `.tsx`, `.mts`, `.cts` | Full support |
| Go | `.go` | Full support |
| Java | `.java` | Full support |
| C | `.c`, `.h` | Full support |
| C++ | `.cpp`, `.cc`, `.cxx`, `.hpp` | Full support |
| C# | `.cs` | Full support |
| Ruby | `.rb` | Full support |
| PHP | `.php` | Full support |
| Lua | `.lua` | Full support |
| Scala | `.scala`, `.sc` | Full support |
| Bash | `.sh`, `.bash` | Full support |
| JSON | `.json` | Full support |
| Swift | `.swift` | Parser available (disabled) |
| Kotlin | `.kt` | Parser available (disabled) |
| Dart | `.dart` | Parser available (disabled) |

---

## Protocol Details

### JSON-RPC 2.0 Format

All requests and responses follow the JSON-RPC 2.0 specification.

**Request:**

```json
{
  "jsonrpc": "2.0",
  "id": <string | number | null>,
  "method": "tools/call" | "tools/list",
  "params": {
    "name": "<tool_name>",
    "arguments": { ... }
  }
}
```

**Success Response:**

```json
{
  "jsonrpc": "2.0",
  "id": <request_id>,
  "result": {
    "content": [
      {
        "type": "text",
        "text": "<json_result>"
      }
    ],
    "isError": false
  }
}
```

**Error Response:**

```json
{
  "jsonrpc": "2.0",
  "id": <request_id>,
  "error": {
    "code": <error_code>,
    "message": "<error_message>",
    "data": { ... }
  }
}
```

### Methods

| Method | Description |
|--------|-------------|
| `tools/list` | List all available tools |
| `tools/call` | Execute a tool |

---

## Error Handling

### Standard JSON-RPC Error Codes

| Code | Name | Description |
|------|------|-------------|
| -32700 | `PARSE_ERROR` | Invalid JSON was received |
| -32600 | `INVALID_REQUEST` | The JSON is not a valid request |
| -32601 | `METHOD_NOT_FOUND` | Method does not exist |
| -32602 | `INVALID_PARAMS` | Invalid method parameters |
| -32603 | `INTERNAL_ERROR` | Internal JSON-RPC error |

### LeIndex-Specific Error Codes

| Code | Name | Description |
|------|------|-------------|
| -32001 | `PROJECT_NOT_FOUND` | Project directory not found |
| -32002 | `PROJECT_NOT_INDEXED` | Project exists but not indexed |
| -32003 | `INDEXING_FAILED` | Project indexing failed |
| -32004 | `SEARCH_FAILED` | Search operation failed |
| -32005 | `CONTEXT_EXPANSION_FAILED` | Context expansion failed |
| -32006 | `MEMORY_LIMIT_EXCEEDED` | Memory limit exceeded |

### Error Response Format

Every error response includes a structured `data` field with:
- `error_type`: Machine-readable error classification
- `suggestion`: Actionable guidance for resolving the error
- Additional context fields specific to the error type

**Example: Project Not Indexed**

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "error": {
    "code": -32002,
    "message": "Project not indexed — call leindex_index or pass project_path to auto-index",
    "data": {
      "project": "/home/user/my-project",
      "error_type": "project_not_indexed",
      "suggestion": "Pass project_path to any tool to auto-index on first use, or call leindex_index explicitly."
    }
  }
}
```

**Example: Search Failed**

```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "error": {
    "code": -32004,
    "message": "Search failed: no results for query",
    "data": {
      "error_type": "search_failed",
      "suggestion": "Ensure the project is indexed. Try a different query or increase top_k."
    }
  }
}
```

**Example: Memory Limit Exceeded**

```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "error": {
    "code": -32006,
    "message": "Memory limit exceeded",
    "data": {
      "error_type": "memory_limit_exceeded",
      "suggestion": "Reduce token_budget, use pagination (offset/limit), or re-index with a smaller scope."
    }
  }
}
```

---

## Latency, budgets, and performance

LeIndex does not cancel correctness-critical MCP work at a wall-clock
deadline. Indexing is an owned job and remains queryable after a client
disconnect. Read/status tools return their live/core result first; optional PDG
traversal accepts bounded `max_latency_ms` plus `allow_partial` and reports
`pdg_status: "partial"` when the enrichment budget is exhausted. This budget
never aborts a database transaction, snapshot publication, or index job.

Core retrieval is always TF-IDF plus applicable PDG metadata. With ONNX
enabled, neural vectors are the default semantic companion and may be
reported as `ready`, `initializing`, `failed`, `absent`, or `not_used_exact`;
terminal neural failure never removes the core result.

### Memory Management

LeIndex automatically manages memory:
- Cache spilling to disk when memory budget is exceeded
- LRU eviction for infrequently accessed data
- Configurable memory limits

### Token Budget Recommendations

The `token_budget` parameter controls how much context is included in responses.
Choose your budget based on the task:

| Use Case | Recommended Budget | Rationale |
|----------|-------------------|-----------|
| Quick symbol lookup | 500–1000 | Just name, type, file, signature |
| File summary overview | 800–1500 | Symbol list + dependency counts |
| File summary with source | 2000–4000 | Full source code of key symbols |
| Symbol lookup with callers | 1500–2500 | Definition + caller/callee lists |
| Deep analysis (single question) | 3000–6000 | Multi-hop PDG traversal, data flow |
| Deep analysis (comprehensive) | 6000–10000 | Full transitive context expansion |
| Project map (small project) | 1500–2000 | Full directory tree |
| Project map (large project) | 3000–5000 | With `offset`/`limit` pagination |
| Batch symbol lookup (4 symbols) | 4000–6000 | ~1000–1500 per symbol |
| Edit preview | 1000–2000 | Diff + affected symbols |
| Impact analysis | 2000–4000 | Transitive dependency tree |

**Rules of thumb:**
- Start with the default and increase only if the response feels truncated
- For batch operations, multiply per-item budget by count
- Responses include a `truncated` flag when the budget was exhausted
- Higher budgets don't slow down the query — they only increase response size

### Engram (query embedding phrase-book)

Opt-in (`LEINDEX_FEATURE_ENGRAM=1`, default off). A neural query embedding is a
pure function of the embedder and the exact query text, so it does not depend on
the project, the index or any generation. Engram stores those vectors in a
persistent, content-addressed table and serves a repeated query without waking
the embedder (no worker spawn, no model digest, no network round trip).

- **Key:** `blake3(embedder identity, dimension, exact query text)`. The identity
  for the local ONNX embedder is model name + dimension + size and modification
  time of the resolved model and tokenizer files; for a remote provider it is
  provider + model + endpoint + dimension (never credentials). Replacing the
  model produces a different key, so stale vectors are never served. If the
  identity cannot be established the phrase-book is bypassed.
- **Storage:** `~/.leindex/engram/` (`$LEINDEX_HOME/engram`, or
  `$LEINDEX_ENGRAM_DIR`), user-level and shared by every project and branch. One
  immutable row per entry (`<2 hex>/<64 hex>.vec`), written by staging + atomic
  rename, verified against a blake3 checksum on every read; a corrupt or
  truncated row is deleted and counted as a miss. A small in-process front serves
  hot repeats without touching the disk.
- **Bounds:** 20,000 rows / 256 MiB by default (`LEINDEX_ENGRAM_MAX_ENTRIES`,
  `LEINDEX_ENGRAM_MAX_MB`); least recently used rows are evicted down to 90% of
  either limit. Only real embedder output is stored, never a TF-IDF fallback.
- **Scope:** query embeddings only. Index-time neural embeddings are reused by the
  existing global embed cache (`LEINDEX_FEATURE_GLOBAL_EMBED_CACHE`, on by
  default); ranked results are served by the existing result cache. Neither is
  duplicated here, and the TF-IDF signal is unaffected.
- **Determinism:** search results are unchanged; a cached vector is byte-identical
  to the one the embedder produced.

### Diagnostics and Health Monitoring

The `leindex_diagnostics` tool returns enriched health information:

```json
{
  "name": "leindex_diagnostics",
  "arguments": { "project_path": "/project" }
}
```

Response includes:
- `pdg_loaded`: Whether the PDG is in memory
- `pdg_estimated_bytes`: Estimated in-memory size of the PDG (`nodes×200 + edges×64`)
- `search_index_nodes`: Number of nodes in the search index
- `index_health`: Overall health status (`"healthy"`, `"stale"`, or `"empty"`)
- `cache_entries`, `cache_bytes`: LRU cache utilization
- `rss_bytes`, `total_bytes`: Process and system memory
- `spilled_entries`, `spilled_bytes`: Disk-spilled cache entries

> **Note:** The PDG and search index are stored directly in the `LeIndex` instance,
> not in the LRU cache. This means `cache_bytes` may be 0 while the PDG is fully loaded.
> Use `pdg_estimated_bytes` and `search_index_nodes` for accurate in-memory data size.

### Performance Tips

1. **Start, then poll**: Call `leindex_index` with the default `wait=false`; poll the returned job rather than retrying a second build
2. **Use `token_budget`**: Limit context expansion for large codebases (see table above)
3. **Incremental Re-index**: Set `force_reindex: false` to skip unchanged files
4. **SSE for large projects**: Use streaming or job polling for projects with 1000+ files
5. **Paginate Large Results**: Use `offset`/`limit` on `find`, `project_map`, `search`
6. **Batch Symbol Lookups**: Use `symbols[]` array instead of multiple single calls
7. **Scope Your Queries**: Use `scope`, `paths` or `include_globs` on `find`, or `path` on `phase`, to narrow results

---

## Authentication

LeIndex MCP server does not implement authentication. It is designed for local development use only.

**Security Recommendations:**
- Bind to `127.0.0.1` (default) for local-only access
- Use a reverse proxy with authentication if exposing remotely
- Run in a trusted network environment

---

## Design Decisions and Evaluated Proposals

### Distributed Indexing — Not Beneficial

**Evaluation:** Distributed indexing (partitioning parsing/analysis across multiple
machines) was evaluated and determined to be unnecessary for LeIndex's use case:

- **Indexing is already fast**: ~3-5 seconds for 500 files on a single machine
- **Incremental indexing eliminates re-work**: Only changed files are re-parsed (~50ms)
- **MCP is inherently single-process**: The stdio transport runs as a subprocess;
  adding distributed coordination would increase latency, not reduce it
- **No shared state benefits**: Each developer indexes their own project locally;
  there's no multi-user benefit from shared infrastructure
- **Complexity cost**: Distributed systems introduce failure modes (network partitions,
  coordinator availability) that are disproportionate to any throughput gain

**Recommendation:** Keep single-process architecture. If indexing speed becomes an
issue for very large monorepos (50k+ files), consider parallel parsing within the
process (already partially implemented via rayon) rather than cross-machine distribution.

### Advanced Analytics (Code Churn, Tech Debt) — Deferred

**Evaluation:** Code churn tracking and tech debt quantification were evaluated:

- **Code churn** requires `git log` analysis (commit frequency per file, author
  activity, change rate). This is orthogonal to tree-sitter parsing and would require
  a dedicated repository history data source
- **Tech debt** quantification is inherently subjective and varies by team convention.
  Automated metrics (cyclomatic complexity, dependency depth, test coverage) are
  already partially covered by the existing `complexity` scores and hotspot detection
- **Existing coverage**: Phase analysis already identifies complexity hotspots,
  high-dependency modules, and potential risk areas — these serve the same purpose
  as tech debt metrics for most practical use cases

**Recommendation:** The existing complexity scoring and hotspot detection in
`leindex_phase_analysis` effectively address the need for tech debt awareness.
Code churn tracking could be added as a future `leindex_git_insights` tool using
repository history data, but is not a priority for the MCP server.

### Cache Architecture — PDG Direct Storage

The PDG and search index are stored directly in the `LeIndex` instance fields, not
routed through the `CacheStore` LRU cache. This is by design:

- The PDG is the **primary data structure** — it's always needed and should never be
  evicted while the project is active
- The LRU cache is for **secondary/derived data** (analysis results, serialized
  snapshots for disk spilling)
- `cache_bytes = 0` in diagnostics is correct when no secondary data is cached;
  use `pdg_estimated_bytes` for actual in-memory data size

The warming strategies (All, PDGOnly, SearchIndexOnly, RecentFirst) handle the case
where the process restarts and needs to reload spilled data from disk.

---

## Versioning

The MCP server version matches the LeIndex crate version. Check version via:

```bash
leindex --version
```

Or via the health endpoint:

```bash
curl http://localhost:3000/health
# {"status":"ok","service":"leindex","version":"2.0.0"}
```

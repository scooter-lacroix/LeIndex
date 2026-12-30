<div align="center">

<img src="leindex.jpeg" alt="LeIndex" width="500"/>

[![Rust](https://img.shields.io/badge/Rust-1.89%2B-orange?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![MCP](https://img.shields.io/badge/MCP-Server-purple?style=flat-square)](https://modelcontextprotocol.io)
[![Release](https://raw.githubusercontent.com/scooter-lacroix/LeIndex/badges/version-badge.svg)](https://github.com/scooter-lacroix/LeIndex/releases/latest)

</div>

The standard Cargo build has no Blood dependency. On Linux x86-64, a pinned
Blood kernel can accelerate dense trigram extraction without changing index
files or search results. See the [hybrid build and verification guide](https://github.com/scooter-lacroix/LeIndex/blob/master/docs/BLOOD_HYBRID.md).

# LeIndex

**Find the code a change touches, not just the lines that match.**

LeIndex indexes a repository locally so a developer or coding agent can find a
symbol, read its source, and see which code depends on it. Exact and semantic
search help you find a starting point; the code graph helps you decide what to
inspect next. Use the same tools from the CLI or an MCP client.

[Project site](https://scooter-lacroix.github.io/LeIndex/) ·
[Install](#quick-start) ·
[MCP setup](https://scooter-lacroix.github.io/LeIndex/docs/mcp.html) ·
[Releases](https://github.com/scooter-lacroix/LeIndex/releases)

### Try a change-impact query

What else could break if you change how a booking releases a seat?
Run this in the extracted [sample project](https://scooter-lacroix.github.io/LeIndex/examples/seat-booking.zip)
with [LeIndex v2.2.1](https://github.com/scooter-lacroix/LeIndex/releases/tag/v2.2.1) on your PATH:

```bash
leindex index .
leindex tools run leindex_analyze --set mode=impact --set symbol=release_seat
```

The graph reports two direct callers: one for cancellations and one for expired
holds. For an agent, those two paths are a better starting point than every
mention of seats in the repository. [Follow the walkthrough](https://scooter-lacroix.github.io/LeIndex/docs/quickstart.html)
to read the exact source next.

---

## v2.0.0 — the resource revolution, completed

v2.0.0 rebuilt LeIndex around one idea: **a code index should never be the
biggest process on your machine.** The architecture work (one user-scoped
daemon + tiny stdio shims, content-addressed generation storage, a streaming
bounded indexing pipeline, an admit/defer/reduce memory controller) is
benchmarked in [`BENCHMARKS.md`](BENCHMARKS.md) — including MRR@10 = 1.0000
against the v1.9.5 baseline, so none of it cost retrieval quality. The
final rounds of hardening, all measured on this repository's own source
(457 files / 20,500 nodes / 122,000 edges):

| | before | after |
|---|---:|---:|
| Re-index tail after "saving to storage..." | 85.7 s | **5.0 s (17x)** |
| Neural embeddings recomputed per re-index | 10,242 rows | **only changed content** |
| Concurrent embed daemons after a config change | stacked (OOM'd a 64 GiB box) | **1, RSS-capped, idle-evicted** |
| Silent degradation in tool responses | empty relations as fact | **explicit notes + direction labels** |
| One-shot CLI vs MCP feature parity | enrichment silently skipped | **same enrichment, honest budgets** |

How: a **client-side content-addressed embedding cache** (probe hits locally,
embed only misses — an all-hit run never loads the model), edge-level **PDG
diffing** on save (unchanged graphs write nothing), a **single-daemon policy**
with zombie-aware cleanup and a sibling-aware memory floor, and honest
reporting end to end (impact direction labels, `impact_note` when a zero
could mean degradation, `signature_scope` on incremental counts).

### The intelligence stack behind it

- **37 active language grammars** today — Rust, TypeScript/JavaScript, Go,
  Python, Java, C/C++, C#, Ruby, PHP, Swift, Kotlin, Scala, Elixir, Erlang,
  Haskell, Zig, R, and more — on a roadmap to **100+**; each grammar is an
  individually gated crate that cannot regress the build
  ([`docs/LANGUAGES.md`](docs/LANGUAGES.md)).
- **Documentation is first-class**: markdown/rst/adoc/txt files index as
  heading-section nodes, so "how do generations work" retrieves the exact
  ARCHITECTURE section — not the whole handbook.
- **Leiden community detection** (feature-flagged, default on) clusters the
  call/data/containment graph; `project-map` can group by community and
  `impact-analysis` reports community crossings.
- **SCIP precision tier** (on by default; `LEINDEX_FEATURE_PRECISION_INGEST=false` disables):
  when a language indexer such as `rust-analyzer scip` is present, LeIndex
  merges its exact definitions and relationships into the PDG — upgrading
  heuristic edges to confidence 1.0 and marking precision-confirmed symbols.
  Missing indexers degrade silently to the tree-sitter tier.
- **Engram query phrase-book** (opt-in: `LEINDEX_FEATURE_ENGRAM=1`): a persistent,
  content-addressed table of neural query embeddings under `~/.leindex/engram/`.
  A repeated query is served without waking the embedder (no worker spawn, no
  network round trip); keys include the embedder identity, so a changed model
  never serves stale vectors. Bounded (20,000 rows / 256 MiB, LRU) and reported in
  `leindex_analyze mode=diagnostics`. Query embeddings only; index-time neural
  reuse is the existing global embed cache.

The retrieval quality claims are gated by a deterministic benchmark —
internal fixtures plus a vendored subset of the CoSQA (ACL 2021)
human-annotated query/code benchmark — see
[`docs/baselines/AGENT_TASKS_METHODOLOGY.md`](docs/baselines/AGENT_TASKS_METHODOLOGY.md).

---

## What agents see: 5 MCP tools

Five routers instead of twenty schemas — a `mode` / `action` argument picks the
operation, every other argument passes straight through:

| Tool | Selector | Branches |
|---|---|---|
| `leindex_explore` | `mode` | `search` (hybrid semantic, default) · `find` (exact text / regex / symbol names — indexed, always live, **any path on disk**) · `structural` (AST pattern) · `symbol_lookup` · `read_file` · `read_symbol` · `project_map` · `file_summary` · `context` |
| `leindex_analyze` | `mode` | `deep` (semantic + PDG traversal, default) · `impact` (transitive blast radius) · `diagnostics` · `phase` (5-phase architectural review, bounded by `max_latency_ms`) |
| `leindex_edit` | `action` (required) | `preview` → `apply` (dry-run supported) · `rename` (atomic multi-file, preview-first) · `write` |
| `leindex_manage` | `action` | `index` (pollable job, default) · `state` (usable? generation, phase, freshness) · `projects` · `evict` · `lease` · `cleanup` (retention, dry-run) |
| `leindex_git` | `action` | `status` · `diff` (PDG-enriched) · `log` · `show` · `blame` · `branch` · `remote` · `add` · `commit` · `checkout` · `stash` · `tag` · `merge` · `rebase` · `push` · `reset` · `force` (mutations are **preview-only**) |

`find` is a native trigram index (the technique behind Zoekt) built with each
index run: about a millisecond on a 700-file repository, results always read from
the live file, and any directory outside the index is scanned on the fly with no
setup. Every branch takes `tier` (`l0` card · `l1` overview · `l2` full detail),
and argument detail lives in the `leindex://tools/guide` MCP resource. The
original per-tool names (`leindex_search`, `leindex_edit_apply`, …) still work
as direct calls.

Every tool is also on the CLI — the same handlers, the same output:

```bash
leindex tools list --verbose
leindex tools inspect leindex_explore
leindex tools run leindex_explore --set mode=find --set pattern=retry
leindex tools run leindex_explore --args '{"mode":"search","query":"retry policy","top_k":5}'
```

---

## Give an agent just the context it needs

Start with symbol lookup and use the graph to find related code. Read a targeted
source range rather than passing whole matching files to the model. The tools
can return different levels of detail, so the agent can start small and request
more when it needs it.

For measured examples and their baselines, see the
[benchmark methodology](docs/TOOL_SUPREMACY_BENCHMARKS.md). Results depend on
the query and repository.

---

## Quick start

**Install** (choose one route, then run `leindex setup` to provision neural search):

Check the [latest release](https://github.com/scooter-lacroix/LeIndex/releases/latest)
for a matching prebuilt archive. [v2.2.1](https://github.com/scooter-lacroix/LeIndex/releases/tag/v2.2.1)
ships Linux x64 and ARM64, Apple Silicon macOS, and Windows x64 archives, but
no Intel macOS or native Windows ARM64 archive. On Windows x64, extract the
matching ZIP, keep `bin/` and `lib/` together, and add `bin/` to your `PATH`
or use the full path to `leindex.exe`. If no archive matches, use the Cargo
option when its Rust and native build requirements are available.

**Linux/macOS shell installer:**

```bash
curl -fsSL https://raw.githubusercontent.com/scooter-lacroix/LeIndex/master/install.sh -o install-leindex.sh
bash install-leindex.sh && "${CARGO_HOME:-$HOME/.cargo}/bin/leindex" setup
```

**Cargo (build from source):**

```bash
cargo install leindex
leindex setup
```

**PyPI (bootstraps the Rust binary via Cargo):**

```bash
pip install leindex && leindex setup
```

**npm wrapper availability:** npm and the native release are published
separately. On a fresh install, the public `@leindex/mcp@1.9.5` wrapper follows
the latest GitHub release but expects a separate `leindex-embed` executable.
It can't complete a prebuilt install from an integrated-worker bundle that
omits that file. Use one of the native routes above unless a compatible
wrapper has been published to npm.

The setup wizard selects local Qwen3 ONNX, managed EmbeddingGemma2 GGUF, an
external embeddings server, or the existing configuration. TF-IDF and the PDG
remain available without a neural provider. Non-interactive `--neural` selects
local Qwen3; use `--embedding keep` to retain an existing route. Managed
services (`leindex services list|start|stop`) own the llama-server process on
Linux; `auto_start = true` brings them up on demand for runtime embedding
calls (`--check` never starts services).

For the long-lived `leindexd` process, use the user-facing lifecycle commands:
see [`docs/DAEMON.md`](docs/DAEMON.md), or run `leindex daemon --help`.

```bash
leindex setup --embedding qwen3 --cpu
# Linux managed service: explicit compatible runtime, or verified official download
leindex setup --embedding embeddinggemma2 --download-llama cpu --gpu-layers 0
# Alternative: --llama-server /absolute/path/to/llama-server
leindex setup --embedding remote --embedding-endpoint http://127.0.0.1:9000/v1 \
  --embedding-model your-served-model
leindex setup --check
```

ONNX `--cpu`/`--gpu amd|nvidia` selects a local execution provider; llama.cpp
`--gpu-layers` controls managed offload independently. Official runtime backends
are `cpu`, `vulkan`, and `cuda` on supported Linux architectures. Managed setup
binds loopback only; use an authenticated external server for nonlocal inference.
Remote routes do not require ORT or a local Qwen model. `--check` makes a bounded
embedding request without starting services; start a stopped managed service first.
See [neural setup](docs/NEURAL_SETUP.md) for authentication, dimensions and templates.

### System One (experimental decision gate)

System One is an **experimental** typed-decision gate: a small decision model
validates tool calls before they run (pre-gate) and classifies search results
before they reach your agent (post-gate). It fails open — any provider problem
leaves calls and results untouched — and ships off by default.

1. **Build with the feature**: `cargo install leindex` already includes it —
   `system-one` is a member of `full`, the default feature set. Explicitly
   naming `--features system-one` is harmless if you prefer to be obvious.
   `leindex setup --check` reports `build (system-one feature): yes`.
2. **Provision a decision model.** `leindex setup --system-one` writes the
   `[system_one]` section and, for the default `laya` provider, asks which
   Laya backend to use: `external` (the fresh-install default) prompts for
   an existing HTTP endpoint, with optional model and `api_key_env` values
   (empty = provider default / no key); `managed` (explicit choice, Linux)
   prompts for the llama-server binary and an absolute Laya
   GGUF path (for example `ggml-org/Laya-GGUF` on Hugging Face) and writes a
   `[services.laya]` section the gate derives its endpoint from. One
   llama-server serves one model, so the embeddings service must use a
   different port. On GPUs, pin the device explicitly
   (e.g. `extra_args = ["-ngl", "99", "--device", "Vulkan1"]`) — auto device
   selection can pick an integrated GPU.
3. **Arm the runtime flag** in every process that serves MCP or runs the CLI:
   `export LEINDEX_FEATURE_SYSTEM_ONE=1` (and set the same variable in your
   MCP client's `env` block). Configuring `[system_one]` alone never enables
   the gate.
4. **Verify**: `leindex setup --check` reports the gate `active` with
   `probe: provider answered`. The probe sends a real decision request
   (timeout: `system_one.timeout_ms`). `--check` never starts the managed
   service: start it beforehand or the probe fails, even with
   `auto_start = true`.

Fail-open tuning lives in `[system_one]`: `mode` (`off`/`shadow` — decide and
log only —/`enforce`), `pre_gate`, `post_gate`, `timeout_ms`, and the
`relevant_min`/`instructions_max`/`top_n`/`tau_apply` thresholds. See
[`leindex.toml.example`](leindex.toml.example) and
[`docs/NEURAL_SETUP.md`](docs/NEURAL_SETUP.md#configuration-and-system-one).

Inspect or edit configuration without rerunning setup:

```bash
leindex config path
leindex config show
leindex config get search.search_mode
leindex config set search.search_mode '"hybrid"'
leindex config unset indexing.embeddings.remote_endpoint
leindex config validate
```

Values passed to `config set` are TOML; strings need the inner double quotes.
Store API-key environment variable names, never credentials, in shared config.

**Index and search:**

```bash
leindex index /path/to/project     # ~seconds; re-indexes are delta-priced
leindex search "authentication flow"
leindex analyze "how authorization is enforced"
```

**Connect your agent** (MCP stdio, using the installed `leindex` binary):

```json
{
  "mcpServers": {
    "leindex": {
      "command": "leindex",
      "args": ["mcp"]
    }
  }
}
```

If your MCP client can't find `leindex` on `PATH`, set `command` to the full
path to the installed binary. To expose experimental features to the spawned
server, pass them in an `env` block; an MCP server only sees variables its
client sets:

```json
{
  "mcpServers": {
    "leindex": {
      "command": "leindex",
      "args": ["mcp"],
      "env": { "LEINDEX_FEATURE_SYSTEM_ONE": "1" }
    }
  }
}
```

Zed, Cursor, VS Code, and Claude Code configuration snippets are in
[`docs/MCP.md`](docs/MCP.md). Long-running servers self-exit after
`[mcp] idle_timeout_secs` (default 1800) and evict idle engines after
`engine_max_idle_secs` (default 600).

**Environment variables:** `LEINDEX_HOME` (storage root, default
`~/.leindex`), `LEINDEX_PORT` (HTTP server, default 47500), `ORT_DYLIB_PATH`
(ONNX Runtime override). Memory rails — `LEINDEX_WORKER_MAX_RSS_MB` (default
10240), `LEINDEX_WORKER_MIN_AVAILABLE_MB` (default 2048),
`LEINDEX_REGISTRY_MAX_HEAP_MB` (default 1536), the Engram bounds
`LEINDEX_ENGRAM_MAX_ENTRIES` (20000) and `LEINDEX_ENGRAM_MAX_MB` (256) — plus the escape hatches
`LEINDEX_CLI_SHUTDOWN_DAEMON`, `LEINDEX_ALLOW_MULTIPLE_EMBED_DAEMONS`, and
the `LEINDEX_FEATURE_*` rollout kills catalogued in
[`.env.example`](.env.example). The full System-One walkthrough — build flag,
wizard, runtime flag, MCP `env` block, verification — is in the
[setup section](#system-one-experimental-decision-gate). `[system_one]`
provider keys live in [`leindex.toml.example`](leindex.toml.example)
(`laya` targets a local Laya model — managed llama-server backend or an
external endpoint with an optional `api_key_env` name; the remote
`jev`/`typesafe`/`openai` providers take `base_url`, `model`, and
`api_key_env` — the environment variable *name*, never the key itself).


---

## How it works

Tree-sitter parses every source file into symbols that feed two layers over
the same nodes: a TF-IDF lexical corpus and a Program Dependence Graph
(call edges, data flow, containment). The configured neural worker embeds
the same nodes for semantic scoring, joined after readiness — terminal
failure preserves the complete TF-IDF/PDG result.

```
Codebase → Tree-sitter → PDG + TF-IDF (core, always) → neural join → hybrid ranking
```

- **Indexing is resumable and delta-priced.** Phase checkpoints
  (scan → parse → pdg → lexical → neural) resume after interruption;
  re-indexes only re-embed changed content; unchanged PDG edges write
  nothing (`save_pdg` diffs at the edge level).
- **Generations are immutable and content-addressed.** Publication uses a
  staging→promote pattern with blake3-hashed layers; no-op reindexes are
  byte-identical, and `leindex retention --gc` keeps the store bounded.
- **Memory is bounded by construction.** Streaming pipeline, admission
  control (admit/defer/reduce — never error), a single RSS-capped embed
  daemon with idle eviction, and byte-budgeted registry eviction.

---

## Use cases

- **Understanding unfamiliar codebases** — ask questions instead of reading every file
- **Onboarding** — find relevant code without tribal knowledge
- **Legacy exploration** — surface logic buried in decades of code
- **AI coding assistants** — give LLMs real structural context over MCP
- **Refactoring with confidence** — impact analysis and previews before touching disk
- **Cross-project search** — query multiple repositories at once

---

## Under the hood

- **18+ MCP operations behind 5 tools** — search, navigation, analysis, git reads, and safe editing (preview/dry-run/preview-only defaults on every destructive path)
- **Flexible embedding backends** — TF-IDF, local ONNX models (Qwen3), a managed llama.cpp GGUF service (EmbeddingGemma2), or remote OpenAI-compatible providers
- **System One decision gate (experimental)** — pre/post-gate validation of MCP calls and search results by a local typed-decision model, off by default, fail-open
- **Honest degradation everywhere** — direction labels on impact figures, notes when enrichment was skipped, `signature_scope` on incremental counts, freshness footers separated from machine-readable JSON
- **5-phase analysis** — structural scan, dependency map, logic flow, critical path, synthesis; freshness-aware and incremental
- **Dashboard source** — Bun + React development UI; start with the CLI or MCP for the workflows above
- **MCP transports** — `leindex serve` for HTTP and `leindex mcp --stdio` for local clients
- **Built in Rust** — fast, low-memory, safe concurrency

---

## Learn more

- [`BENCHMARKS.md`](BENCHMARKS.md) — resource benchmarks, model bake-off, acceptance-gate evidence
- [`docs/NEURAL_SETUP.md`](docs/NEURAL_SETUP.md) — EmbeddingGemma2 remote preset, llama-server/vLLM recipes, local CPU/GPU provider setup, and fallback troubleshooting
- [`docs/MCP.md`](docs/MCP.md) — MCP integration for every major client
- [`CHANGELOG.md`](CHANGELOG.md) — full release history, including the v2.0.0 post-release fix rounds
- [`ARCHITECTURE.md`](ARCHITECTURE.md) / [`RUST_ARCHITECTURE.md`](RUST_ARCHITECTURE.md) — system design

## Report an issue

If a query misses a relationship or installation fails, share your release
version, operating system, and the smallest public or synthetic reproduction
you can make. Please omit credentials, private paths, and private source.
[Open an issue](https://github.com/scooter-lacroix/LeIndex/issues/new/choose)
or see the [contribution guide](CONTRIBUTING.md).

## License

See [LICENSE](LICENSE) and the [licensing policy](LICENSING-MITNC.md) for
material-specific terms. For a published release, refer to the notices at
that release's tag.

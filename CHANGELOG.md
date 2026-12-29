# Changelog

All notable changes to the LeIndex project are documented in this file.

## [2.5.0] - Unreleased

- Native Linux x86-64 builds can opt in to a pinned, statically linked Blood
  kernel for dense trigram extraction with `LEINDEX_USE_BLOOD=1`. Rust remains
  the default. No index format change, runtime compiler,
  additional process, or network access is introduced. Other targets, short
  inputs, and kernel refusals keep the existing Rust extractor.
- Symbol-name searches borrow valid UTF-8 directly from the index until a match
  needs an owned name. Ranking, ordering, and live line conversion are unchanged.

## [2.2.1] - 2026-12-01 - Live search and Git status repairs

- Keep edits, additions, and renames visible in warm exact search. Scope file
  inventory before metadata reads, reuse request-local freshness checks, and
  avoid a second full inventory walk after a symbol miss.
- Get live Git status without opening a project index for clean worktrees or
  worktrees with only untracked changes. Tracked changes still receive
  graph-only symbol enrichment when an index is available.
- Check that the clean-status benchmark really uses a clean worktree and that
  timed calls succeed; introduce real edits after indexing for the search cases.
  The latency, hydration, and memory limits are unchanged.

### Dependency and release integration

- Refresh TOML, BLAKE3, tokenizers (including tokbench), clap, rand test
  tooling, dirs and dialoguer against the current lockfile. Resolve the Tokio
  runtime and test-helper updates without adding a second WebSocket stack.
- Preserve explicit nulls in unrelated YAML settings while validating targeted
  config edits against the typed runtime schema.
- Preserve the working bincode 1.3.3 cache codec: bincode 3.0.0 intentionally
  fails compilation. Do not restore libsql, which was removed from the runtime;
  the compatibility feature remains available without the retired dependency.
- Refresh the CI artifact, Python, Pages, secret-scanning and GitHub release
  actions. Require complete platform bundles and verify release identity and
  exact public crate/PyPI availability; missing credentials or registry errors
  are not successful publication.

### Text-search index upgrade on Unix

Unix (including WSL) rebuilds its derived text-search index as version 5 at
`textindex/index-unix.bin`, relative to the project's storage directory. The
new index records both seconds and nanoseconds of file change time. A normal
indexing run or a search that needs the index can build it. This format change
does not migrate the project's graph or other indexes.

Windows keeps version 4 at `textindex/index.bin`. Updated Unix and Windows
do not overwrite each other's text indexes in shared project storage. Version
4 does not identify which OS wrote the file. It may still take up disk space;
the upgrade does not delete it.

The Unix rebuild needs permission to create a private staging directory under
`textindex`. Until the new index is available, text searches use live file
scans, and symbol-definition searches cannot return indexed definitions from
that root.

## [2.2.0] - 2026-11-27 - PR #117 review remediation: the five routers, finished

96 commits since `v2.1.5`, spanning eight feature lanes merged into the router
surface, review findings closed through round 21, and a dependency security sweep.
About 33k lines land and under 4k are removed, nearly all of it new module code plus
its tests under `src/cli/`, `src/search/` and the new `tools/tokbench` crate.

### The routers were shells; this range fills them in

`tools/list` already advertised the five routers at `v2.1.5` — `leindex_explore`
(`mode`), `leindex_analyze` (`mode`), `leindex_edit` (`action`, required),
`leindex_manage` (`action`), `leindex_git` (`action`) — and the branch lists were
already the ones shipped today, with two exceptions noted below. What those branches
did was thin: `leindex_git`'s own module doc said of the mutating actions *"There is
no `confirm` argument and no apply side."* Eight lanes (`a-output`, `b-edit`,
`c-find`, `d-git`, `e-read`, `f-run`, `g-symbols`, `h-bench`) were built and merged
to give each branch real behaviour, with cross-lane contracts so one lane's
renderers, budgets and diagnostics reach the others.

- **`git` mutations apply for real.** A bare mutating call returns a dry-run plan
  plus a `preview_token`; re-sending the call applies it. `confirm:true` covers the
  safe subset (`add`, `commit`, `push`). New: `src/cli/mcp/git_apply.rs` and
  `git_apply_exec.rs`, plus a shared `git_apply_staging.rs` for planning and
  applying additions. Regression tests live alongside each module, including
  `git_apply_test.rs`, `git_apply_binding_test.rs`, `git_apply_staging_test.rs` and
  `git_apply_exec_test.rs`.
  - The token is bound to the argv, the HEAD commit and a hash of the `git ls-files
    -s` inventory, so a plan cannot be replayed against a tree that moved; the
    inventory hash refuses a truncated listing.
  - `git add` runs under `--literal-pathspecs` (a *global* option, so it precedes
    the subcommand): `--` stops option parsing but not pathspec expansion, so a
    directory holding a file literally named `*` would otherwise have staged
    everything — including the `.env` the guardrail had just excluded.
  - Bulk adds consult `git check-ignore -z --stdin` so ignored paths are never
    staged, with exit 1 read as "none of these are ignored" rather than as an error.
  - Force-push binds an explicit `--force-with-lease` expected value instead of
    the implicit lease against a remote-tracking ref that a background `fetch` can
    advance — and force-push is never reachable on `confirm` alone: it needs
    `force:true` plus a `confirm_text` equal to the string the plan printed, plus
    the token.
  - Bulk adds exclude likely secrets (`.env*`, `*.pem`, `id_rsa*`, `*.key`,
    `credentials*.json`, `*secret*`) and runtime artefacts from directory
    discoveries, listing them under `excluded` with a warning; an explicit path or
    `allow_sensitive:true` stages them anyway.
  - `commit` takes `paths` with git's native pathspec-commit semantics (untracked
    files are not silently swept in) and `trailers`, one `--trailer` line each.
  - Commit ids are validated against the repository's real object format, so a
    SHA-256 repository's 64-digit oid is accepted instead of silently yielding no
    lease; an unborn branch asks git rather than assuming SHA-1's 40 zeros.
  - A timed-out child is killed by process group (`process_group(0)`, then
    `kill(-pgid, SIGKILL)`), and `GIT_DIR` is cleared on every git child, not only
    the mutation path.
- **`leindex_manage` gains two branches.** `action=run` runs an allow-listed
  command with no shell, a canonicalised cwd that must stay inside the project, one
  deadline covering both the child and output collection, and a `~300`-character
  summary plus a `log://` handle back into the capped, scrubbed log. `action=
  how_to_test` resolves the gate command for a path, cached per project root against
  the `(path, mtime)` of every manifest the discovery read, and honouring the
  manifest's declared `[[test]]` targets and autolib rules.
- **`explore mode=symbol_lookup` answers more.** New `call_sites.rs` ranks every
  direct caller (site line plus test classification, non-test callers first, files
  read and parsed through one cache); `usages.rs` answers "who constructs `Foo`"
  and "who matches `Shade::Dark`" from the syntax tree — construction and
  pattern positions only, never comments, strings, or type-position mentions —
  and `tests_mode.rs`'s `tests_for` returns the tests that exercise the symbol with
  the exact command that runs each, bounded and reporting truncation.
- **Reads got their own module.** `read_paths.rs` adds stable handles
  (`path#symbol`, `path#L600-800`), elided reads (focus span verbatim, sibling
  top-level items collapsed to signature lines with `expand:` handles), and a
  bounded per-session ledger that dedups served reads.
- **`find` gained paging.** New `find_paging.rs`: a continuation token carries the
  query and the exact position it resumes from (per-file cursors keyed by the
  token's `next_offset`), so a page cannot silently re-derive its own position from
  how the caller spelled the previous one — while a caller who prefers `offset`
  keeps that, unchanged. `engine_paging.rs` and `engine_scan.rs` are splits of
  `engine.rs`, not new behaviour: `engine.rs` had crossed the repository's line
  budget, and the scan/windowing pipeline and the per-file hit construction moved
  out into siblings that re-export through `super`.

### Review remediation

Every CodeRabbit / tzar / codex / gemini finding on this surface is fixed and pinned
with a red-verified test, cited by round and comment id where the reviewer supplied
one. `v2.1.5` already carried findings through round 20; this range adds rounds
through 21 and closes the ones those rounds found on the new code. The ones that
changed observable behaviour:

- Blank lines survive numbering in a selected read range (#116).
- Diagnostics resolve through a symlinked project root (#118).
- Top-level spans are chosen by containment, not by name (#122) — a nested span
  could otherwise be returned as "top level".
- Applied-line offsets translate order-independently: replacements run in descending
  start order, but the net shift at a boundary is computed from the spans that end
  before it.
- Symbol lookup keeps the alternate answers and matches variant payloads instead of
  dropping answered rows.
- Truncation notices state the true total; no listing invents a continuation, and
  the phase-4 hotspot list is labelled as the ranked sample it is.
- A failed git mutation passes its stderr through `LogScrubber` before it can reach
  an MCP response, so hook chatter or URL-embedded credentials cannot leak.

### tokbench: a task-3 parse miss now carries the output it failed to parse

`test_task3_leindex_end_to_end_on_fixture` failed twice in 26 runs, both times
while the machine was saturated with compiles: the fixture's `cargo test` output
carried no `panicked at crates/provider-openai/src/lib.rs:LINE` text, so the
parser returned `None`. The assertion was right to fail — it refuses to claim a
located failure that is not there — but its note said only `failing line parsed
as None, want Some(44)`, discarding the one artefact that identifies the cause,
and the raw output lives in a per-session log that is gone before CI logs are
read. Both task-3 arms (native and leindex) now append the last six non-empty
lines of the output they searched to that note. Nothing about the pass/fail
condition changed, and 24 subsequent runs of the suite passed.

### Dependency security sweep: eight live RUSTSEC vulnerabilities retired, plus one "unsound"

`cargo audit` reported eight live vulnerabilities on this tree — all eight on
the QUIC stack — plus one informational `unsound` warning, which audit counts
separately and leaves out of its failure gate. All nine are fixed by the
patched release. `deny.toml` still carries `ignore = []`, so none is
suppressed.

- `quinn-proto` 0.11.16 -> 0.11.19. Seven advisories against the QUIC state
  machine, each reachable only from a remote peer: zero-length STREAM frames
  panicking the `RangeSet` during unordered reads (RUSTSEC-2026-0338),
  `MAX_STREAM_DATA` opening streams beyond the negotiated limit (-0523),
  a bypassed stream-reassembly memory guard (-0341), a long Retry token
  panicking or exhausting memory in a client (-0524), unbounded growth of
  pending connection-ID retirements (-0339), a peer's minimum ACK delay
  panicking when ACK_FREQUENCY is transmitted (-0340), and zero-length
  DATAGRAM frames bypassing the receive buffer limit (-0342). The fixes
  landed in 0.11.18; 0.11.19 is the current release in that line.
- `quinn-udp` 0.5.15 -> 0.5.16, and `quinn` 0.11.11 -> 0.11.12 to match. The
  UDP receive loop could spin after a truncated datagram
  (RUSTSEC-2026-0538); 0.5.16 is the patched release in that line.
- `rustix` 1.1.4 -> 1.1.6. The `xattr` getters marked unwritten bytes as
  initialised when handed a zero-length buffer, so a `Vec` sized to its
  capacity had its length set past its capacity over memory that was never
  written — undefined behaviour reachable from safe code
  (RUSTSEC-2026-0486, informational `unsound`). Patched in 1.1.6, which is
  what the resolver now selects.

`quinn` reaches this tree only through `reqwest`'s `http3` feature edge
(`cfg(not(target_arch = "wasm32"))`); `remote-embeddings` and `system-one`
enable `reqwest`, and CI's `cargo deny check advisories` runs with
`--all-features`, so the widest graph is the one the gate evaluates.

The resolver re-derives nine `windows-sys` edges and one `getrandom` edge while
it takes these bumps: `errno`, `tempfile` and `winapi-util` (plus the `windows-sys`
selection for `anstyle-query`, `anstyle-wincon`, `nu-ansi-term`, `socket2`,
`stacker` and `termina`) move to a lower `windows-sys` line already present in the
lock. Every affected requirement admits it (`errno` and `rustix` `>=0.52, <0.62`,
`tempfile` `>=0.52, <0.62`, `quinn-udp` `>=0.52, <=0.61`, `winapi-util`
`>=0.48, <=0.61`), no `windows-sys` version leaves the graph, and none of it
compiles on Linux.

### Version parity, MSRV, and the release body rebuilt from three sources

Every published surface read `2.1.5` at the tag and reads `2.2.0` now: `Cargo.toml`
and `Cargo.lock`, the four `package.json` files (root, `dashboard/`, `pi/`,
`packages/npm-leindex-mcp/`), PyPI's `pyproject.toml` and its runtime
`__version__`, and the three installers. `release.yml`'s `detect` job compares all
of them against `Cargo.toml` and exits 1 on the first mismatch, so a bump that
touched only `Cargo.toml` would fail the release before any build started — the
reason AGENTS.md calls this out as a same-change rule.

The MSRV moved twice: `rust-version = "1.88"` at `v2.1.5`, then `1.89` with the
`rusqlite` 0.41 / SQLite security bump, whose `libsqlite3-sys` 0.39 declares 1.88
and `rusqlite` 0.41 declares 1.89. The installers' preflight floor followed —
1.88 in all three at `v2.1.5`, 1.89 in all three now — and the Rust badge read
`1.85` in three READMEs and `1.75` in the Chinese one; all four badges read `1.89`
today, matching `Cargo.toml`.

The release notes themselves were `git log --no-merges` output only, so they never
named the version, dropped every lane/PR merge (the only top-level description of
multi-lane work), listed `wip(...)` orchestrator safety snapshots as shipped
changes, and truncated the tracked `CHANGELOG.md` in the process. `release.yml` now
assembles the body from the curated `## [<version>]` section first, then merges
(minus `Merge branch 'x' into y` integration steps), then individual commits (minus
`wip(...)` and `chore(release)`), writing to a scratch `release-body.md`. Four new
tests in `tests/release_bundle_packaging_test.rs` pin exactly that — the curated
lead, merge inclusion minus integration steps, the `wip` filter, and a body path
matching the file the step writes.

### Setup: one quiet test fix in this range

`test_layer_search_hydration_matches_graph_rebuild` now pins
`LEINDEX_FEATURE_REMOTE_EMBEDDINGS` off alongside `NeuralSearch`, and sandboxes
`LEINDEX_HOME` to an empty directory for the whole test. Both legs of the
equivalence were resolving an embedder from the ambient config: the graph-rebuild
leg asks the config alone, while the layer-restored leg uses the persisted
embedder, so on a host whose config resolved any embedding route the rebuilt
engine scored neurally while the restored one stayed TF-IDF. The same commit gates
`build_neural_embedder` on the canonical `is_neural_enabled` switch, so a daemon
client cached by an earlier caller can no longer re-arm local neural scoring for
every later consumer of the process — which is what let a flag pinned off still
score neurally in a test.

The remaining setup entries that used to sit under this file's `[Unreleased]`
heading describe work that was already in the `v2.1.5` tree, and are recorded
there instead.

## [2.1.5]

### Setup: embedding routes, managed llama.cpp, config subcommands

- `leindex setup` gains route selection: local Qwen3 ONNX (`--embedding
  qwen3`), a managed EmbeddingGemma2 GGUF service on Linux (`--embedding
  embeddinggemma2` with an explicit `--llama-server` path or a verified
  official `--download-llama cpu|vulkan|cuda` runtime), and external
  OpenAI-compatible servers (`--embedding remote`). `--embedding keep`
  preserves the existing route across reruns.
- Official llama.cpp downloads pin tag `b11574` and verify the archive
  against SHA256 metadata from GitHub's HTTPS release API before extraction.
- New `leindex config` subcommands (path/show/get/set/unset/validate) expose
  the shared config file without rerunning setup.
- `--check` runs a bounded, never-spawning readiness probe (embeddings route
  and System One gate) instead of only reporting static configuration.

### Setup fixes: config escape hints, System One probe

- `config set`/`config unset` failures caused by dangling cross-references
  (`embeddings.remote_service`, `system_one.service`, `active_preset`,
  `presets.<n>.service`) now name the exact `leindex config unset <key>` escape;
  previously every `config set` failed while such a reference existed, with no
  unstick path in the error.
- `config unset` also repairs multi-dangling configurations: removing one
  dangling reference no longer fails because another pre-existing one remains.
  The repair saves only when nothing else is invalid — a pre-existing reference
  never masks other violations, and the reported error is the masked one, not
  the reference — while references the edit itself creates (deleting a service
  that is still referenced) are still refused.
- `leindex setup --check` no longer dies with "Cannot start a runtime from
  within a runtime" when the System One laya probe runs. The CLI wraps every
  command in a tokio runtime, so a `block_on` there panics, and a
  `block_in_place` branch would panic too: inside a current-thread runtime
  `Handle::try_current()` still answers `Ok`, but there is no blocking pool to
  hop to. The probe therefore builds a scratch current-thread runtime and drives
  the request on a thread that owns it (`std::thread::scope`, so the borrowed
  `asker` and `request` need no clone) — the one shape correct from the
  interactive wizard, a multi-threaded runtime, and a current-thread one.
- Setup documentation overhauled: README (and package mirrors) document the
  System One gate (experimental) with build/wizard/flag/verify steps and an
  MCP `env` block; INSTALLATION and INSTALLATION_RUST cover managed services,
  System One provisioning, expanded verification, and the sharp edges learned
  during bring-up (all-or-nothing `config set`, GPU device pinning, one model
  per llama-server, reindex-on-model-change, probe spawn semantics, release-LTO
  memory pressure); NEURAL_SETUP expands Configuration and System One with mode
  semantics, thresholds, and Laya GGUF sourcing.
- `.env.example`'s feature-flag header already lists `RemoteEmbeddings` among the
  flags that are ON by default — the value `FeatureFlag::default_value` returns —
  so the header and the code agree without an edit.

### Added

- Rebuilt `leindex setup` as inline-by-default, with explicit `--fs` fullscreen mode.
- Added daemon lifecycle commands: `status`, `start`, `stop`, and `restart`.

### Changed

- Migrated canonical setup configuration to v2 YAML while preserving documented configuration families, including `services.*`.
- Added atomic migration of legacy auto-generated TOML to `config.yaml`, retaining the source as `.toml.migrated`.
- Kept local EmbeddingGemma2 llama-server exempt from external-embedding validation.
- Updated package metadata and installers for the 2.1.5 release.

## [2.1.1]

### Review fixes: inventory budgets, embedding prompts, checkpoint honesty

> Versioning note: 2.0.4 was never published (it lived only on this branch),
> so the review fixes below ship in 2.1.1. 2.0.4 does not exist as a release.

- File inventory no longer reports a truncated listing when nothing was
  withheld. The result budget was checked BEFORE the predicate ran, so a walk
  that had already admitted `limit` matching files called itself incomplete on
  the next dirent even when the predicate rejected it. Because the last dirent
  is `read_dir` order, the same tree reported completeness or truncation at
  random — a CI-only flake that never reproduced locally. The check now runs on
  an admitted file, so `limit: true` means "a match was withheld" again.
- Streaming neural documents whose path falls outside the project no longer
  keep a fixed-length path tail as their embedding title. `strip_prefix` having
  failed, the code cannot tell checkout components from project ones, so
  `/home/alice/src/main.rs` put `alice` on the wire to a remote provider. The
  fallback is now the file name alone; identity never includes the title, so
  cached vectors stay correctly keyed.
- `template_fingerprint` length-prefixes its parts. A bare NUL separator is not
  injective: a document template ending in a separator and a query template
  starting with one produced the same fingerprint and therefore shared a cache
  namespace across two different template pairs.
- `apply_doc_template` substitutes in a single left-to-right pass and never
  rescans a substituted value, so a title containing the literal `{text}`
  (a source file named `{text}.rs`) can no longer swallow the document body.
- Checkpoint resume restores every persisted tier before accepting a
  checkpoint, verifies the restored total against the recorded row count, and
  pins the Matryoshka policy tag so a checkpoint taken under a different
  slicing policy is rejected rather than resumed into differently-shaped rows.
  Comment corrected where it claimed the comparison ran for every checkpoint.
- `git diff` drains stderr concurrently instead of after the fact. A child that
  filled the 64 KiB stderr pipe blocked before finishing stdout, deadlocking
  the handler; a truncated readable re-run is now reported as truncated.
- Structural search distinguishes deadline skips from read failures, reports
  inventory truncation when a deadline halts the walk, and folds an incomplete
  listing into `has_more` instead of presenting a partial scan as complete.
- Structural search reports multi-capture bindings (`$$$ARGS`) that ast-grep
  stores outside its single-capture map, resolves `Makefile`/`CMakeLists.txt`
  by filename before the extension probe, and detects a scan that finished
  past its deadline instead of presenting an over-budget run as a clean page.
- Disabling `LEINDEX_FEATURE_MATRYOSHKA` mid-rollout is now a real rollback:
  a restart treats the tier-only generation's identity-only canonical header
  as no neural state (TF-IDF-only scoring) instead of seeding a query vector
  that scored every node 0.0 under the configured neural weight. The header
  survives, so re-enabling the flag resumes the generation.
- Installer scripts keep their executable bit; a committed-mode guard fails
  CI on any release bump that drops it (third recurrence), and
  `leindex_structural` is classified read-only for the System-One gate.

## [2.0.0] - 2026-09-30 - Four tools, native text search, millisecond cold starts

Reconstruction and continuation of the tool layer after the local working tree
was lost; everything below is on `v2.0.0` and covered by tests.

### Default model: fine-tuned int4 Qwen3 embedder from a pinned public repo

- `leindex setup` now provisions the code fine-tune
  [ScooterLacroix/qwen3-embed-0.6b-int4-code](https://huggingface.co/ScooterLacroix/qwen3-embed-0.6b-int4-code)
  (revision-pinned at `2228b18e`) instead of the upstream export. The download
  set is the complete external-data pair — graph shell
  (`qwen3-embed-0.6b-dynamic-uint8.onnx`, ~859 KiB) plus weights sibling
  (`.onnx_data`, ~316 MiB) plus tokenizer — installed flat so external data
  resolves; the repo hosts no `config.json` and none is required.
- Presence/verification treat the shell + weights as ONE installable unit: a
  shell without its `.onnx_data` (the classic half-copied install) or vice
  versa is incomplete, the size floor applies to the pair, and tampering with
  either file fails checksum verification.
- Combined with the KV-cache input fix (the export declares 56
  `past_key_values.*` inputs the worker now feeds), a fresh `setup --neural`
  downloads, installs, and passes a real 1024-dim embedding smoke test against
  this model.

### Four tools instead of twenty

- `tools/list` advertises `leindex_explore` (`mode`), `leindex_analyze` (`mode`),
  `leindex_edit` (`action`, required — an ambiguous call must not guess at a
  mutation) and `leindex_manage` (`action`). The operation is a discriminator
  argument; all other arguments are forwarded unchanged to the existing handler.
  The advertised listing is well under half the size of the old one and is
  guarded by a size test.
- Every router accepts `tier` (`l0` identity card, `l1` overview, `l2` full),
  points at the `leindex://tools/guide` resource for per-branch arguments, and
  answers unknown tools/branches with a "did you mean" hint as an `isError`
  result. `leindex://docs/q` is a one-screen cheat sheet.
- The original tool names (dotted/dashed spellings included) stay callable but are
  not advertised. `LEINDEX_MCP_LEGACY_TOOLS=1` advertises them;
  `LEINDEX_MCP_SCHEMA=oneof` switches `tools/list` to `oneOf` + `discriminator`
  schemas (the form `leindex tools schema` prints).
- `leindex tools list [--verbose]`, `tools inspect`, `tools schema`, `tools run`.
- New `leindex_analyze mode=git_diff`: working tree / staged / commit / range,
  changed hunks mapped to PDG symbols, callers and affected files.

### Native text search replaces grep and text_search

- New `leindex_explore mode=find` (`leindex_find`): an in-process, memory-mapped
  trigram index (the technique behind Zoekt) with regex→trigram query planning.
  About 1 ms per search on a 700-file repository (was ~980 ms for the previous
  text search); the index is 2.4 MB and builds in ~150 ms during indexing.
- Always correct: hits are read from the live file; files edited, added or never
  indexed are detected and scanned directly. Any directory or file on the
  machine can be searched with `paths` — a live parallel scan, no index, no side
  effects. Hits carry their enclosing symbol from the index (no PDG load).
- Unbounded but paged (`limit=0`, `offset`, `next_offset`), smart-case, whole
  word, include/exclude globs, context lines, `output` = matches | files | count
  | symbols, `target=symbols` for definitions by name (exact first).
- `leindex_grep_symbols` and `leindex_text_search` are removed; calls by those
  names, and the `grep`/`text` modes, redirect to `find`. The grep tool's
  semantic mode is gone (`mode=search` covers it).

### MCP hangs fixed (MCP hung while the one-shot CLI was fine)

- Semantic search reported "Project not indexed" on every cold MCP session: the
  need-based hydration change stopped loading the search engine and search never
  hydrated it. The CLI pre-loads everything, which hid it.
- The stdio loop handled requests serially: one slow call (a cold auto-index
  measured at 10 s) blocked `ping` and everything queued behind it. Requests now
  run concurrently behind a dedicated writer thread, with panic-safe replies,
  bounded concurrency, drain-on-EOF, and idle-exit suppressed while calls run.
- First-use auto-indexing inside a tool call held the request for the whole
  index. In a server it now starts/joins the owned background job and waits at
  most `LEINDEX_AUTO_INDEX_WAIT_MS` (default 5000).
- stdio now answers `prompts/*` and `resources/*` like HTTP and socket.

### Cold-start performance

| Cold first call | before | after | after + prewarm |
|---|---:|---:|---:|
| `explore search` | 3.6 s | 1.3 s | ~30 ms |
| `explore context` | 2.7 s | 1.2 s | ~30 ms |
| `analyze deep` | 3.3 s | 1.4 s | ~130 ms |
| `explore symbol_lookup` | 754 ms | 212 ms | ~20 ms |
| `explore project_map` | 876 ms | 351 ms | ~15 ms |
| `analyze impact` | 817 ms | 225 ms | ~20 ms |
| full forced index (this repo) | 14.2 s | 9.8 s | — |

- Search engine restore 1.39 s → ~0.15 s (interned `Arc<str>` tokens and node
  ids, staged postings, fast hasher). PDG load 710 ms → ~165 ms (bulk load without
  the throw-away incremental trigram build, streamed rows and only needed columns,
  no edge self-join, no JSON parse for empty edge metadata). PDG fingerprint is
  hashed in parallel. TF-IDF document-frequency pass runs in parallel.
- Background pre-warm after `initialize` (`[mcp] prewarm = "full" | "graph" | "off"`,
  default `full`): the default project's graph, then its search engine, load while
  the model is still thinking. Only already-indexed projects; never builds an
  index or creates storage.
- Opportunistic staleness refreshes run on a small, low-priority thread pool
  (at most half the cores, capped at two, nice +10 on Linux) so background work a
  caller did not ask for no longer competes with the foreground call.
- `leindex_manage action=phase` no longer creates a project or starts a competing
  refresh (41–78 s before, ~7 s cold and <1 s warm now); the validator shares the
  graph copy-on-write instead of deep-cloning it per request.
- Off-lock hydration: the graph and search engine are built on a detached copy
  and swapped in, so calls that need neither (`read_file`, `git_status`, `find`)
  no longer wait behind the background pre-warm. Tools declare what they need
  (`Hydration::{None, Graph, Full}`) and the router loads it before the handler
  takes the project lock.
- Search snapshot v2: an integer-addressed inverted index (token dictionary +
  sorted postings, `search/search/token_index.rs`) replaces the two hash-of-hash
  string maps. Engine restore 750 ms → ~125 ms, snapshot 25 MB → 15 MB, far less
  resident memory. Existing v1 snapshots are ignored and rebuilt: run
  `leindex index --force` once (or any reindex) to write the new format.
- Indexing: TF-IDF pass 2 (enrichment, tokenization, vectors) runs across cores
  with admission and hoisting applied in node order (identical output); the text
  index builds beside the neural phase. Forced index of this repository
  14.2 s → 6.7 s.
- Storage: superseded generations were never removed unless someone ran
  `leindex retention --gc`, so every index left another full copy behind (this
  repository: 13 generations + 460 MB of job scratch = 2.5 GB for 20 MB of
  source). A successful index now keeps the current generation and its rollback
  predecessor and caps completed job artifacts: 2.5 GB → ~550 MB, and it stays
  there.
- One-shot CLI: `leindex tools run` no longer loads the whole graph and search
  engine up front. Each tool loads what it needs, like the MCP server:
  `find` 420 ms → 19 ms, `read_file` → 18 ms, graph tools ~230 ms, search/deep
  ~400 ms (they need the engine).
- Indexing: file-summary enrichment no longer UTF-8-validates the whole file for
  every symbol (quadratic in symbols per file); a full rebuild adopts the built
  graph instead of re-inserting it into an empty one; nodes of a file share one
  path allocation; the persisted-graph loader probes row ids with a cheap hasher.
- Daemon architecture (wire v2), on by default. `leindex mcp` is now a
  synchronous, `std`-only shim that runs before the async runtime exists and
  copies bytes to one per-user `leindexd`, so any number of editors share one
  loaded graph and search engine per project. The daemon single-winner lock is
  a kernel `flock` (no stale-pid heuristics); the connection opens with a hello
  carrying the client's cwd, which starts warming that project immediately and
  supplies `project_path` for calls that omit it; tool calls run concurrently
  per connection (the socket loop used to be serial, the same hang the stdio
  transport had); idle connections are no longer dropped after 30 s; the daemon
  idles out only when no client is attached (default 15 min); stale daemons are
  replaced, or bypassed when other clients are attached. See `docs/MCP.md`.
  Previously the daemon path was compiled out of default builds, so every
  session ran a full 150 MB inline server.
- Engine pass (measured with callgrind on a symbol-bearing build):
  - `ProgramDependenceGraph` kept its BFS scratch buffer in a `Mutex` shared by
    every traversal, so the two parallel indexing passes (two traversals per
    symbol, all cores) serialized on one lock. Local buffer: TF-IDF pass 1
    1.8 s → 0.8 s.
  - `normalize_symbol` (run for every call target and comparison in cross-file
    resolution) chained five `replace` calls: one pass now, ~10% of indexing CPU
    saved; proven identical to the old chain on 20,000 generated strings.
  - `preceding_doc_context` decoded the whole file prefix for every symbol;
    it now walks back a line at a time (identical output, tested against the old
    code).
  - The graph trigram index serialized in hash-map order, so its bytes (and
    content hash) differed on every save and the blob was rewritten each time.
    Now deterministic, on a fast hasher.
  - `save_pdg` diff: sequential edge scan + in-memory membership instead of a
    semi-join, no per-edge allocations, fast hashers ; community persistence writes only changed assignments through
    prepared statements (0.64 s → 0.41 s); pass 2 hands finished batches to a
    dedicated appender thread and no longer hashes content for a neural cache
    that is off; TF-IDF embedding probes a word→slot map (~50 probes per node,
    not 768).
  - Loading: the search snapshot is decoded and restored on a second thread
    while the graph is read, and edge rows are decoded on a third over their own
    read-only connection. Cold `search` 440 ms → ~300 ms; pre-warm loads both
    together.
  - Rename/edit validation parses the before/after of every changed file (and
    the syntax pass) in parallel, and impact analysis fans its per-symbol
    traversals out across cores (same per-symbol caps, same result set).
  - Signature-only extraction. Drift reads only `name`, `parameters`,
    `return_type`, `visibility`, `is_method` and `byte_range`, but ran the full
    parse path (calls, flow facts, complexity, docstrings, imports). A
    thread-local `LiteGuard` and `CodeIntelligence::get_signatures_lite` (the
    default delegates to `get_signatures_with_parser` under the guard, so a
    parser never has to opt in) gate the expensive leaf helpers in all 17
    parsers. Equivalence tests assert the header fields are identical between
    lite and full output for every language fixture. Drift memoises signatures
    by (language, blake3 of content) and now also treats a sync↔async change as
    a signature change (`is_async` was extracted but never compared).
    `docstring` remains parse-only: it is not persisted on `Node`.
  - One shared, seedless `FastHasher` (`src/fast_hash.rs`: 8 bytes per step,
    folded 128-bit multiply, final avalanche) replaces SipHash in the PDG
    indexes, extraction maps, traversal sets, trigram postings and the row-id
    maps of the graph loader, and the two bespoke hashers are gone. Tests cover
    determinism, prefix/padding collisions, avalanche (~50% of output bits flip
    per input bit), bucket uniformity of the low bits and of hashbrown's top 7
    bits, and that bincode output is byte-identical to a std map (existing
    snapshots still load). Loader maps are pre-sized from a row count.
  - The import-check name corpus moved from a per-validator `OnceLock` (rebuilt
    by every per-request validator) onto the PDG, memoised against a
    process-unique node revision that changes on every node add, remove or
    mutation; clones share it until they diverge.
  - Measured on this repository against the start of this pass (`8ce59b5`),
    release build, deterministic whole-process instruction counts (callgrind,
    one-shot CLI): rename preview −13.9%, symbol lookup −9.0%, impact −9.0%,
    search −4.3%. Warm session (daemon), median of 20 calls, two alternating
    rounds: rename preview 47.5 / 176.6 ms → 25.1 / 22.8 ms, deep 12.9 / 16.9 →
    9.2 / 8.0 ms, symbol lookup 24.0 / 21.2 → 11.2 / 11.5 ms, search
    14.1 / 14.6 → 10.6 / 8.9 ms; the `find` (grep) branch is unchanged (~12 ms).
    Cold one-shot wall time is flat within run-to-run noise (interleaved
    symbol lookup 208 vs 211 ms) apart from rename preview (252 → 203 ms):
    process start, SQLite and git dominate it.
  - Forced full index of this repository: 14 s → ~6–7 s (fresh clone, release
    build: 7.2 s at the start of this pass, 6.9 s now).
  - Error and welcome text now names the four routers
    (`leindex_manage action=index`) instead of retired tool names.
- Agent skill: `integrations/skills/leindex-toolkit` is now
  `integrations/skills/leindex-code-intelligence`, rewritten for the four tools;
  the Claude Code hook, `MCP_COMPATIBILITY.md`, `docs/CLI.md`, `docs/AGENT_GUIDANCE.md`
  and the pi skill use the router names.
- Phase analysis: a run whose phases are all cached no longer loads the graph
  (warm ~500 ms → ~17 ms), and the file inventory is hashed in parallel.

### Added

- **Engram** (opt-in, `LEINDEX_FEATURE_ENGRAM=1`): a persistent,
  content-addressed phrase-book of neural query embeddings under
  `~/.leindex/engram/`. A repeated query is served without waking the embedder
  (no worker spawn, no model digest, no network round trip). Keys are
  `blake3(embedder identity, dimension, exact query text)`; the identity is the
  model name, dimension and size + mtime of the resolved model and tokenizer
  files (local ONNX) or provider/model/endpoint/dimension without credentials
  (remote), so a replaced model never serves stale vectors, and an unknown
  identity bypasses the table. Rows are immutable, written by staging + atomic
  rename and verified against a blake3 checksum on read (a corrupt row is
  deleted and counted as a miss); the table is bounded (20,000 rows / 256 MiB,
  `LEINDEX_ENGRAM_MAX_ENTRIES`, `LEINDEX_ENGRAM_MAX_MB`) with LRU eviction and a
  small in-process front. Only real embedder output is stored. Hit/miss/entry
  counters appear under `engram` in `leindex_analyze mode=diagnostics`. Scope:
  query embeddings only. Index-time neural vectors are already reused by the
  global embed cache, and ranked results by the existing result cache.

### Fixed

- **A warm session paid +130–240 ms on every fourth graph-tool call, for ever.**
  The registry re-launches a background incremental scan whenever
  `is_stale_fast()` is true and drops its stale cache when that scan ends. Three
  things kept the answer true after a scan that found nothing to do: (1) the
  "No changes detected" path recorded a stale `tree_oid`, so a commit that
  touched nothing indexed left the index flagged as tree-drifted; (2) it did not
  advance the `leindex.db` reference time, so a new non-indexed file in a source
  directory kept the directory-mtime sentinel firing; (3) the nested-manifest
  walker did not apply the scanner's own `tests/fixtures/**` exclusion, so any
  repository with a fixture `Cargo.toml` or `package.json` was permanently
  "stale". Each request then ran `git status`, `git ls-files` ×2,
  `git rev-parse` and a hash pass beside the foreground call. All three are
  fixed (a clean scan now acknowledges the tree and the directory time; the
  walker shares the scanner's exclusion). Four regression tests fail without the
  change and a fifth checks that a real source edit is still detected. While the
  loop was active, warm p90 for graph tools on this repository was 141–217 ms;
  it is now 9–13 ms, and steady-state calls dropped from ~12 ms to ~7 ms because
  nothing contends with them.
- Quality Gates feature matrix: `--no-default-features --features minimal` and
  `--features onnx` did not compile (`migration` needs `storage`;
  `eval::{agent_tasks,external_suite}` need `cli`; one bench, two examples and
  one test lacked `required-features`/`cfg` guards), plus dead-code and
  `unused_mut` warnings in those configurations. All four configurations now
  pass `cargo check --all-targets`.
- Eleven source files exceeded the 2000-line Large File gate (largest 3023).
  They are split into child modules and `*_test.rs` files by pure code motion;
  a test that scraped `src/embed/runtime.rs` now reads the whole module.
- Phase analysis and the indexer shared one store but disagreed about which
  files exist and what an import is. The phase run saw dotfiles, ignored paths
  and a different language list, treated every indexed doc as "deleted", and
  saved its resolved-import form of the graph, so a phase call after an index
  re-parsed and rewrote ~100 files and deleted ~4,000 external nodes (62 s), and
  the next index undid it. That flip-flop is also what left the shared graph
  without its docs and made every server start refresh the index. Phase now
  collects exactly the indexer's file set, counts only files that are really
  gone as deleted, and resolves imports in memory without persisting that form
  (index → phase 62 s → 3 s).
- Graph-only hydration read the mutable index root while its search artifacts came
  from the published generation. After any refresh that wrote the root and did not
  publish (a failure, a concurrent run) the two never agreed, so every server start
  rebuilt the search index and never persisted it (~1–2 s on the first calls,
  forever). It now reads the published generation like every other path; covered
  by a regression test.
- Error hints named retired tools (`LeIndex [Grep Symbols]`); they now name the
  `leindex_explore` branches.
- `grep_symbols`' `mode` argument collided with the router selector and clobbered
  it in merged schemas; it is now `grep_mode` (bare `mode` still honoured on direct
  calls), and the merge can no longer overwrite reserved keys.
- Test flake with a 5-test cascade: a fixed wall-clock bound flaked under load and,
  panicking while holding `FLAG_TEST_LOCK`, poisoned it for unrelated tests. The
  lock is poison-tolerant, overrides reset on unwind, and timing bounds scale with
  a measured baseline.

## [2.0.0] - 2026-08-06 - Resource Architecture Transformation

**LeIndex 2.0.0** is a ground-up resource architecture rebuild that collapses the
v1.9.x per-harness heavyweight process model (10 to 20 GiB RSS observed in
production, 2.5 GiB `.leindex/` on a 419-file repo) into a single user-scoped
daemon + tiny stdio shims + shared embed worker, with content-addressed immutable
mmap generations, a streaming bounded indexing pipeline, a fair admission
scheduler that defers instead of erroring, and a measured model profile that fits
a 1 GiB aggregate RAM budget. Every claim below is backed by the shipped
[`BENCHMARKS.md`](BENCHMARKS.md).

### Headline numbers

| Metric | v1.9.5 | v2.0.0 |
|---|---:|---:|
| This repo `.leindex/` footprint | 2.9 GiB | 190 MiB |
| Aggregate steady-state RAM target | >= 10 GiB observed | <= 1 GiB |
| Embed model host RSS | 1.19 GiB (FP16 Qwen3) | 255 MiB (INT8 CodeRankEmbed 137M) |
| Reranker memory | 1.19 GiB | 0 (removed after ablation) |
| Indexing RSS delta across phases | corpus-proportional | 0.06 MiB (flat) |

### Architecture

- **Single user-scoped `leindexd` daemon**: one process owns the project
  registry, scheduler, generation leases, and one IPC channel to the shared
  embed worker. No eager project or model load at startup; idle exit after a
  configurable timeout. The daemon serves the same `all_tool_handlers()` tool
  set as the legacy inline server (byte-identical tool parity, VAL-DAEMON-005).
- **Tiny stdio MCP shims** (`daemon-client` feature): 5 to 15 MiB RSS each,
  holding zero SQLite, zero PDG, zero model runtime, zero Tokio worker pool.
  They forward MCP/JSON-RPC frames byte-faithfully to the daemon over a Unix
  socket (VAL-SHIM-001, VAL-SHIM-003). Three concurrent agent harnesses that
  previously cost 3x heavyweight processes now cost 3x ~8 MiB shims.
- **`leindex-embed` shared worker**: one resident model runtime with
  token/byte-budgeted batching, a global content-addressed embedding cache
  (`~/.leindex/cache/embeddings/`), crash isolation with single retry, and
  digest-aware dedup so a model upgrade creates a new namespace with no
  accidental mixed vectors (VAL-CACHE-001, VAL-CACHE-002, VAL-CACHE-013).
- **Content-addressed immutable generations (CAS)**: generation layers (Db,
  Tfidf, Neural, Pdg, Symbols) are blake3-hashed blobs under
  `.leindex/cas/<2-hex>/<blake3>/`, referenced by `LIDX-GEN1` manifests. Two
  no-op reindexes produce byte-identical DB CAS hashes after VACUUM-normalize,
  eliminating the v1.9.x duplication defect where adjacent generations held
  identical `leindex.db` copies (VAL-CAS-019). Readers mmap blobs zero-copy
  via `GenerationLease` and never touch the writer `Mutex` (VAL-LEASE-005,
  VAL-EQUIV-003).
- **Streaming bounded indexing pipeline**: every stage (scan, parse, PDG,
  TF-IDF, neural) now processes one bounded chunk in and one bounded chunk out.
  The legacy `FileReadCache` (100 to 200 entry LRU retaining source bodies
  across phases) is reduced to a per-chunk scratch buffer of capacity 1. Neural
  enrichment streams directly to CAS-staged rows instead of accumulating
  `Vec<(String, Vec<f32>)>` for the entire corpus (VAL-STREAM-006,
  VAL-STREAM-011, VAL-STREAM-012). RSS is now structurally independent of
  corpus size.
- **Fair bounded scheduler + admission controller**: `WorkBudget` bounds each
  `BoundedJob::step()`, DRR scheduling with class weights prioritizes reads
  over indexing (VAL-SCHED-004, VAL-SCHED-005), same-project duplicate index
  requests coalesce (VAL-SCHED-006), and the admission controller returns only
  `Admit` / `Defer` / `Reduce`, never `Err`. The v1.9.x `MemoryCapGuard`
  bail-at-cap error path is removed from the indexing hot loop: valid repos
  that previously failed on memory pressure now defer and eventually complete
  (VAL-SCHED-008, VAL-SCHED-010, VAL-SCHED-015).

### Footprint reduction

- **CAS dedup collapses generation storage**: 6 full-copy generation
  directories (730 MiB) become 2 CAS-backed manifests (current + previous
  only). The CAS never stores two copies of byte-identical content.
- **Retention policy**: current + previous + leased only; completed jobs are
  deleted immediately on publication; jobs capped at 128 MiB per project
  (VAL-CAS-RET-001..003). The v1.9.x 2 GiB / 115-job accumulation collapses to
  the cap.
- **Sparse TF-IDF**: dense f32 document-term matrix replaced with CSR sparse
  storage. On this repo: 23.1 MiB dense to 1.3 MiB sparse (94.32% reduction),
  top-10 query ranking identical (decision recorded in BENCHMARKS.md Section
  9).
- **Symbol string interning**: repeated `symbol_name` and `file_path` strings
  across PDG nodes are interned into an mmap'd table. On this repo: 77.9% of
  the PDG blob size was duplicated strings, well above the 20% gate.
- **INT8 neural read-path**: SIMD dot-product over INT8-quantized vectors
  matches dequantize-then-f32-dot within 1e-4 relative epsilon and is at least
  1.5x faster than f32 (VAL-READER-002, VAL-READER-003). Production-ready at
  both 384 and 1024 dimensions.

### Model bake-off

- **Winner: CodeRankEmbed 137M INT8.** Selected through LeIndex's full
  fused-retrieval evaluation (TF-IDF + PDG + dense + fragment + reranker
  ablation), not public MTEB scores (anti-cheat charter item 13). MRR@10 =
  1.0000, within the predeclared gate band of the FP16 baseline. Host RSS
  ~135 MiB (model + ONNX session), fits the 350 MiB worker allocation with
  ~195 MiB reserve.
- **Reranker decision: REMOVE.** The no-reranker configuration produces
  MRR@10 = 1.0000, identical to the Qwen3 reranker baseline. The reranker
  does not earn its 1.19 GiB second-model allocation. Saves 1.19 GiB.
- **Anti-cheat compliance (VAL-EVAL-010)**: if no candidate had fit the budget
  at acceptable quality, a CONFLICT REPORT would have been filed instead of
  relaxing gates or manufacturing a metric. The winner genuinely fits.

### Rollout

- All v2.0.0 architectural changes ship behind `LEINDEX_FEATURE_*` flags and
  are flipped to default-on only after all 24 verification scenarios pass and
  every section 16 acceptance gate is evidenced (VAL-ROLLOUT-012).
- The 10-phase rollout (spec section 12.3) preserves an independently runnable
  rollback point at every phase. During the fallback window (phase 9), legacy
  paths remain reachable via `LEINDEX_LEGACY=1`. Legacy code paths are removed
  only after the fallback window completes with zero rollback requests
  (VAL-ROLLOUT-013, VAL-ROLLOUT-014).
- One-shot artifact migration converts legacy full-copy generations to CAS
  format on first run, atomically swapping `CURRENT` last. Idempotent and
  crash-safe (VAL-MIGRATE-001..006). Running migration twice is a confirmed
  no-op.
- Cleanup never touches leased, current, or rollback generations
  (VAL-ROLLOUT-010).

### Memory cap: defer, do not error

The single most user-visible behavioral change: indexing a valid repo under
memory pressure no longer returns an error. The admission controller evicts
idle project caches first, then defers the work, then readmits when memory
frees up. The job eventually completes. This eliminates a class of v1.9.x
failures where large repos could not be indexed at all under `--max-memory`.

### Evidence

Every claim in this entry is backed by [`BENCHMARKS.md`](BENCHMARKS.md), which
digests the pre-v1.9.0 anchor (immutable v1.9.5 "before" picture) against the
post-v2.0.0 baseline ("after" picture) using the same corpora and methodology.
The anti-cheat charter (spec section 2.1) is preserved: no retrieval behavior
disabled, skipped, shrunk, staled, offloaded, or hidden; mmap pages counted
in ledgers; defer, not error; report, not manufacture.

### Version parity

Cargo.toml, installer scripts (`install.sh`, `install_macos.sh`), npm package
metadata (`packages/npm-leindex-mcp/package.json`), PyPI package metadata
(`packages/pypi-leindex/pyproject.toml`, `packages/pypi-leindex/src/leindex/__init__.py`),
root workspace `package.json`, dashboard `package.json`, and the pi
integration `package.json` are all aligned at `2.0.0`.

---

## [2.0.0-postinstall] - 2026-08-07 - Post-install fixes

Five fixes applied after the initial v2.0.0 release, addressing neural search
correctness, PDG storage performance, directory exclusion gaps, log flooding,
and analysis output usability. Commits fa24b963 through cb336753 on the v2.0.0
branch.

### Fixed

- **ONNX embed batching (CRITICAL)**: A missing `else` branch in the embed
  batch loop caused CPU and CUDA providers to skip all sub-batches after the
  first, making neural search silently fall back to TF-IDF. Every sub-batch is
  now processed correctly. Fixed-batch providers (MIGraphX/ROCm) now receive
  padding and trim to satisfy their fixed input shape requirement.
- **Directory exclusion gaps**: Added `packages/` to `SKIP_DIRS`. Added
  hidden-directory and `SKIP_DIRS` post-filtering to the git scan path, which
  previously only filtered the non-git scan path. Hidden directories and
  skip-listed dirs are now excluded regardless of scan mode.
- **Log flooding**: Downgraded the duplicate `node_id` WARN message to DEBUG.
  Daemon and worker now default to WARN log level (was INFO). Added
  `RUST_LOG`/`EnvFilter` support to the daemon. Downgraded per-file read INFO
  to DEBUG to eliminate per-file log noise during indexing.

### Changed

- **PDG storage performance**: Batched SQLite INSERTs (500 per statement) for
  `save_nodes` and `save_edges`, reducing round-trips by ~500x for large PDGs.
  `SerializablePDG` serialization is now clone-free via a borrowed-reference
  shim. `merge_pdgs` uses move semantics to avoid unnecessary allocations. The
  streaming PDG path now routes through `build_fragment_from_parsed` directly,
  eliminating an intermediate allocation.
- **Analysis output**: `format_analysis_output` now prints each search result
  with file path, symbol name, type, line number, and score. Context budget
  increased from 300 to 2000 characters. Results appear before the context
  section. Empty result sets display "No results found" instead of a blank
  output.

---

## [2.0.0-perf] - 2026-08-07 - Performance and ONNX shape fixes

Three fixes applied after the post-install round, addressing ONNX batch shape
correctness for non-dynamic models, SQLite storage throughput, and pipeline
CPU utilization. Commits ce8ab3f8 through 5cdb39e4 on the v2.0.0 branch.

### Fixed

- **ONNX batch shape for non-dynamic models (CRITICAL)**: Non-dynamic models
  (e.g. MIGraphX/ROCm) were incorrectly forced to `batch_size=8`, causing
  shape mismatch warnings and silent TF-IDF fallback on AMD GPU providers. The
  `-dynamic` suffix is now checked before applying the MIGraphX batch size
  override. Non-dynamic models correctly use `batch_size=1`; dynamic models
  retain their fixed-batch padding path.

### Changed

- **Storage performance**: SQLite `PRAGMA synchronous` set to `NORMAL` (was
  `FULL`), improving write throughput with negligible durability risk on local
  SSDs. Per-file operations (node/edge saves, fragment writes) are now wrapped
  in batch transactions instead of individual auto-commits, reducing fsync
  round-trips. Removed a redundant double fsync in the fragment write path.
- **Pipeline performance**: `enriched_node_content` is now computed once per
  node and cached (was recomputed three times per node across PDG construction,
  hashing, and embedding). PDG construction and file hashing are parallelized
  with rayon, utilizing all available CPU cores for the CPU-bound parsing and
  blake3 hashing stages.

---

## [Unreleased] - Release-pipeline fix + consolidated dependency updates

- **Release pipeline fix**: repaired the `VAL-PYPI-008` validation test, which
  asserted the pre-merge `install_embed_worker` bootstrap helper. The test now
  asserts the post-merge worker invariants (`embed_binary` tracking,
  `ensure_worker_present`, and the onnx-gated `leindex-embed` `[[bin]]` in the
  root crate). This unblocked `lint-and-test`, the root cause of the cascading
  release failure (build / GitHub Release / crates.io / index-ready / summary
  all skipped after it).
- **Consolidated dependency updates** from the 20 dependabot PRs #52–#71
  (all closed; bumps land here so the release-fix PR carries everything):
  tokio-tungstenite 0.24→0.29, tower-http 0.6→0.7, lru 0.16→0.18, toml 0.8→0.9,
  sha2 0.10→0.11, rstest 0.23→0.26, serde 1.0.228→1.0.229, chrono 0.4.43→0.4.45,
  libc 0.2.180→0.2.189, once_cell 1.21.3→1.21.4, serde_json 1.0.149→1.0.151,
  blake3 1.8.3→1.8.5, tracing-subscriber 0.3.22→0.3.23, rayon 1.11.0→1.12.0,
  clap 4.5→4.6.5, rand 0.8→0.9, criterion 0.5→0.7, tikv-jemallocator 0.6→0.7.
- **rand 0.9 migration**: `rand::thread_rng()` → `rand::rng()` and
  `Rng::gen_range()` → `Rng::random_range()` in `benches/search_benchmarks.rs`.
- **criterion 0.7 migration**: the deprecated `criterion::black_box` is replaced
  by `std::hint::black_box` across all five benchmark suites.
- **`publish_crates.sh` rewritten**: the old script referenced a multi-crate
  workspace (`crates/`) that no longer exists and hardcoded version 1.5.0. It
  is now a single-crate helper that reads the version from `Cargo.toml` and
  skips already-published versions, mirroring `release.yml`.

## [1.9.5] - 2026-08-01 - Embed-Merge + Fragment Embeddings

The 1.9.1 through 1.9.5 sub-releases below ship together as 1.9.5. They merge
the embedding worker into the root crate, pin the ONNX runtime fix, make every
execution provider runtime-selectable, rework the release pipeline, and add an
opt-in fragment embedding layer backed by a content-hash store.

### [1.9.1] - 2026-08-01 - Feature boundaries + unified config

- Repaired the strict feature DAG: `skip_dirs` is shared across features, graph
  dependencies are gated correctly, and MCP-metric code is gated under `cli`.
- Consolidated neural configuration into `src/config.rs` so the CLI and the
  ONNX worker share one schema and one process cache instead of duplicate
  definitions.

### [1.9.2] - 2026-08-01 - ort rc.13 + all execution providers

- Pinned `ort = 2.0.0-rc.13` from crates.io, which contains the load-dynamic
  deadlock fix (upstream commit `17ed727`).
- Removed the non-propagating `[patch.crates-io]` git patch.
- The `onnx` feature now compiles every runtime-selectable execution-provider
  API (CUDA, MIGraphX, ROCm, CoreML). These are marker/API features only; no
  SDK is linked at build time.

### [1.9.3] - 2026-08-01 - One crate, two binaries

- Merged the `leindex-embed` worker source into `src/embed/`; the root
  `leindex-embed` bin wraps `leindex::embed::worker_main::run`.
- Migrated all integration suites and worker tests to the root crate; retired
  the `crates/leindex-embed` subcrate entirely.
- `cargo install leindex --features onnx` now installs both the `leindex` and
  `leindex-embed` binaries from a single crate.

### [1.9.4] - 2026-08-01 - Truthful provider selection + setup

- Pure `select_auto_from_availability` selection: CoreML -> MIGraphX -> CUDA ->
  CPU, evaluated before session attach so `auto` is never passed to ORT.
- `.error_on_failure()` on EP registration with preserved GPU-to-CPU fallback.
- `rocm` is a deprecated alias that routes to MIGraphX and never registers
  `ort::ep::ROCm`.
- Setup gains Auto and CoreML options with host-aware install candidates and
  persists `auto`; stale PATH workers are rejected via a `--version` check.

### [1.9.5] - 2026-08-01 - Release pipeline + docs

- CI/release reworked for one crate: a Linux compile matrix plus a macOS CoreML
  check, and an encoded `create-release -> publish-crates ->
  crates-index-ready -> undraft-release -> publish-npm/pypi -> summary` job
  graph.
- npm `cargo install leindex-embed` fallback removed; a retired-subcrate guard
  rejects the old package form.
- Version bumped to 1.9.5 and docs synchronized to the one-crate, two-binary
  reality.

### Fragment embeddings (opt-in) + content-hash store

Ships in 1.9.5 alongside the embed-merge (no separate sub-release).

#### Added

- **Fragment embedding layer (opt-in)** — sub-symbol semantic chunks via a
  tree-sitter chunker (ported from Warp's `full_source_code_embedding`) plus
  module-level orphan coverage, so conceptual queries can match the exact
  region that answers them instead of only the whole symbol.
- **Localized content-hash store** — every fragment is addressed by a blake3
  hash of its exact embedded text; incremental indexing is idempotent and
  deduplicated, and the whole layer is fully local (no remote service).
- **Incremental fragment sync engine** — per-file blake3 manifest, skip
  unchanged files, embed-missing-only diffing, generation bump, and
  store → root → manifest persistence ordering with crash self-healing.
- **Fragment search integration** — fragment candidates union into the search
  pool, map back to owner nodes via content hash, fuse as a renormalized
  `fragment` score component, and feed the existing local reranker.
- **Cache-key v2 extension** — `search_cache_key_for` now folds
  `fragment_index_enabled`, `fragment_weight`, and the persisted fragment root
  hash into the key so a config/model change invalidates the result cache.
- **`leindex setup --check` surfaces fragment knobs** — fragment index
  on/off, weight, max bytes, orphan and naive-fallback toggles.

#### Changed

- **Neural-weight default drift fixed** — the `[search] neural_weight` config
  default now matches the scorer-side default (0.4, was 0.3); the dead
  `EmbeddingConfig.neural_weight` knob was removed.
- **`fragment_weight` default tuned to 0.35** — the initial 0.12 produced zero
  conceptual-recall gain in the MRR sweep; 0.35 is the smallest weight with
  real margin over the share-equality boundary.

#### Docs

- README (root, npm, PyPI) and `leindex.toml.example` document the fragment
  index opt-in, config knobs, and the all-local privacy note.

## [1.9.0] - 2026-07-21 - Fast Core Retrieval and Owned Index Jobs

### Added

- Registry-owned single-flight index jobs with phase snapshots, polling, and
  durable generation health metadata.
- Live Git porcelain-v2 inventory/status paths, bounded read-only catalog
  lookups, exact lexical routing, and ephemeral task-context retrieval.
- Rust nested-module/impl/enum extraction, bounded documentation context, and
  first-class TF-IDF/PDG/neural readiness metadata on MCP results.
- Criterion MCP latency benchmark harness and a scheduled performance smoke
  workflow.

### Changed

- TF-IDF and PDG remain mandatory result layers; ONNX-enabled builds now
  actively start/await the configured neural worker for hybrid indexing and
  semantic retrieval, with terminal neural failure falling back to the core.
- MCP tool calls no longer cancel indexing or persistence at a wall-clock
  timeout. Indexing remains owned and queryable after transport disconnects.
- Git status, diagnostics, exact reads, mmap hydration, and search startup no
  longer force eager project hydration or whole-vector heap copies.
- Version parity across all published metadata and installers is `1.9.0`.

### Fixed

- Prevented model startup and daemon spawn-lock contention from blocking the
  Unix socket bind and unrelated exact/core requests.
- Preserved prior generations on index failure and exposed the failed phase
  instead of leaving stale warnings without actionable health data.

## [1.8.4] - 2026-07-10 - Fast Hybrid Retrieval and Reliable Local Embeddings

### Added

- **Validated dynamic Qwen3 model profile**: `leindex setup` provisions [Qwen3 Embedding](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B) from Hugging Face via Hugging Face CLI as `qwen3-embed-0.6b-dynamic.onnx`. The same graph is used with CPU, CUDA, or MIGraphX; setup selects and validates the provider-specific ONNX Runtime package.
- **Hugging Face CLI provisioning**: Setup detects `hf` or `huggingface-cli`, installs `huggingface_hub` through the selected Python/pip path when needed, downloads the model and metadata into a staging directory, then installs them under `$LEINDEX_HOME/models`. A local SHA256 manifest is generated and checked on later setup runs.
- **Search snapshots**: `.leindex/search_snapshot.bin` records the PDG fingerprint and search metadata needed to hydrate TF-IDF and neural mmap indexes without repeating refresh, deduplication, or index-maintenance work on every CLI invocation.
- **Resident Unix embedding service**: CLI and MCP requests share a provider/model/shape-specific local socket worker. The ONNX session, GPU allocations, and MIGraphX compiled-program cache survive short-lived CLI commands and are released after ten minutes of inactivity.
- **Provider diagnostics**: Worker startup records the configured and active execution providers. GPU setup smoke tests fail when the requested CUDA or MIGraphX provider silently falls back to CPU.

### Changed

- **Hybrid retrieval remains node-level**: TF-IDF, neural embeddings, and PDG structural signals continue to index and rank code nodes rather than a separate file/chunk sidecar. Semantic scoring augments symbol, context, impact, and traversal tools without reducing their graph coverage.
- **Batched neural indexing**: CPU and CUDA use dynamic batches of up to 32 with real-size final batches. MIGraphX uses one stable 8-row shape, padding only the final batch or query and discarding padded outputs. Every provider supplies `position_ids`, caps inputs at 128 tokens by default, and preserves request order through IPC.
- **Correct Qwen3 embeddings**: Runtime pooling now selects the final unpadded token and L2-normalizes it, matching the model contract. The previous mean-pooling path produced embeddings that were valid tensors but semantically incorrect for Qwen3.
- **Readiness-gated query enrichment**: Hybrid search uses neural query scoring only after the worker reports ready. TF-IDF and structural retrieval remain the complete core path while neural setup is cold, compiling, unavailable, or unhealthy.
- **Incremental loading**: Unchanged projects load persisted snapshots and mmap vectors directly. Incremental indexing only updates changed PDG nodes; maintenance is performed when the fingerprint or stored artifacts require it.
- **MIGraphX execution**: MIGraphX sessions use ORT graph optimization level 3, a persistent model/version/batch/sequence cache under `$LEINDEX_HOME/cache/migraphx`, stable input shapes, and setup warmup so compilation is not repeated by each command.
- **Version parity**: Cargo, shell installers, root/npm/dashboard/pi package metadata, PyPI metadata, and runtime constants are aligned at `1.8.4`.

### Fixed

- Duplicate node appends now retain one canonical row instead of panicking or emitting duplicate search entries.
- Neural IPC startup and response handling no longer impose multi-second query stalls on an otherwise usable TF-IDF result path.
- Search startup no longer refreshes, deduplicates, and rebuilds unchanged indexes before every CLI or MCP result.
- Setup no longer treats a large ONNX file as verified solely because it exists; model, tokenizer, and config checksums must all match.
- MIGraphX compilation and provider messages are captured in a persistent worker log instead of corrupting MCP stdio or disappearing with a short-lived process.
- Memory-budget runs force direct worker IPC and only reap embedding workers owned by the measured process; they no longer accumulate resident daemons or risk terminating workers from another CLI or MCP session.
- The resident embedding daemon accepts concurrent MCP and CLI connections, serializes cross-process startup with an OS lock, retries transient listener errors, and closes client reader threads deterministically after disconnects or timeouts.
- MIGraphX batching follows the provider that actually initialized, including `auto` selection, and setup waits for the worker startup report before validating GPU activation.
- Corrupt mmap node IDs now produce row-specific hydration errors instead of being silently reported as missing embeddings; mmap embedding copies no longer contain an unchecked slice panic.
- PDG search fingerprints use sorted fixed-size record digests instead of allocating formatted strings for every node and edge.

### Distribution

- Model files are not included in GitHub Release archives, crates.io, npm, or PyPI artifacts. Platform bundles contain `leindex`, `leindex-embed`, and provider-appropriate ONNX Runtime libraries only.
- Linux x86_64 bundles retain MIGraphX runtime support for AMD/ROCm. NVIDIA systems use CUDA ORT, while CPU-only systems use standard ORT. All three providers load the same validated dynamic model installed by `leindex setup`.
- Memory-budget CI no longer downloads a model for its TF-IDF-only workload.

### Upgrade Notes

- Run `leindex setup` after upgrading. Existing fixed-batch or incomplete external-data models are not selected by the 1.8.4 profile; setup downloads and records the validated dynamic model.
- AMD: `leindex setup --neural --gpu amd`. NVIDIA: `leindex setup --neural --gpu nvidia`. CPU: `leindex setup --neural --cpu`.
- The first MIGraphX setup may spend several minutes compiling the graph. Setup warms and caches that program; normal indexing and retrieval reuse the resident worker and cache.

## [1.8.3] - 2026-06-19 - Distribution Remediation and Release Readiness

### Fixed

- **Runtime provider reporting**: Worker startup now reports the provider that actually initializes at runtime instead of echoing the configured preference, so setup and diagnostics no longer imply GPU acceleration when ORT falls back to CPU.
- **Setup ORT discovery parity**: `leindex setup --check` now uses the same non-loading discovery path as runtime diagnostics before falling back through env, config, user-lib, sibling, pip, and system locations.
- **Dynamic loader fallback**: The final `libonnxruntime` bare-name fallback no longer requires a filesystem path to exist before handing resolution to the platform loader.
- **npm package validation**: Removed stale generated binary assumptions from the npm package test path so package checks validate the package-owned wrappers and install logic.

### Changed

- **Version parity**: `Cargo.toml`, `crates/leindex-embed/Cargo.toml`, `Cargo.lock`, `install.sh`, root and npm package metadata, PyPI metadata, and the PyPI runtime version constant are all kept in lockstep at `1.8.3`.

## [1.8.1] - 2026-06-19 — Distribution Pipeline Overhaul: load-dynamic ORT, Setup Wizard, Bundle lib/

### Added

- **Runtime ORT dynamic loading (`load-dynamic`)**: Switched `crates/leindex-embed` from build-time ONNX Runtime linking (`download-binaries` + `copy-dylibs`) to runtime dynamic loading. `cargo build --features onnx` and `--features onnx-migraphx` now build with **zero ORT installed** on the build host. The `ort-lib/` vendored directory, the `.cargo/config.toml` `ORT_LIB_PATH`/`ORT_PREFER_DYNAMIC_LINK` env entries, and the `$ORIGIN` rpath in both `build.rs` files have all been removed.
- **ORt discovery chain**: A new `ort_discovery` module in `crates/leindex-embed` resolves `libonnxruntime` at runtime by searching, in order: `ORT_DYLIB_PATH` env var, `~/.leindex/config/leindex.toml`, `~/.leindex/lib/` (bundled libs), the directory next to the worker binary (release bundle `lib/`), pip `site-packages/onnxruntime/capi/`, and the system dynamic loader paths (`/usr/local/lib`, `/usr/lib`, ld.so.conf).
- **Interactive setup wizard (`leindex setup`)**: A new `setup` subcommand provides an interactive, novice-friendly wizard that installs ONNX Runtime via pip (`onnxruntime`, `onnxruntime-gpu`, or `onnxruntime-migraphx`), downloads the `qwen3-embed-0.6b.onnx` model to `~/.leindex/models/` with SHA256 verification, writes `~/.leindex/config/leindex.toml`, and runs a post-setup embedding smoke test. Non-interactive flags (`--neural`, `--cpu`, `--gpu amd`, `--gpu nvidia`, `--no-neural`) are available for CI and scripts; `--check` prints a read-only status report.
- **Release bundle `lib/`**: GitHub Release archives now ship ONNX Runtime shared libraries under a top-level `lib/` directory (extracted from the `onnxruntime*` pip wheel), alongside `bin/`, `models/`, and `INSTALL.txt`. The AMD (`linux-x86_64`) bundle additionally includes `libonnxruntime_providers_migraphx.so`. The worker discovers these via the sibling-directory discovery source, so the bundle delivers a zero-setup neural experience.
- **`install.sh` bundle path**: The installer now downloads pre-built release bundles (with bundled ORT `lib/` and models) when run outside the repo, copies them into `~/.leindex/`, and runs `leindex setup --check` to report status. The build-from-source path uses `--features leindex/onnx,leindex-embed/onnx` (load-dynamic, no ORT at build time).
- **npm `npm run setup`**: The `@leindex/mcp` package exposes a `setup` script and an `ORT_DYLIB_PATH`-aware MCP wrapper that points the worker at the bundled `lib/` ORT. The post-install hook extracts the bundle, including the `lib/` directory.
- **PyPI `leindex-setup` console script**: `pip install leindex` now installs a `leindex-setup` console script entry point, a bootstrap wrapper that runs `cargo install` on first use, and (when a TTY is attached) offers to run `leindex setup`.
- **Model download with checksums**: `leindex setup` downloads `qwen3-embed-0.6b.onnx`, `tokenizer.json`, `config.json`, `checksums.sha256`, and `LICENSE` from the ONNX-community HuggingFace CDN, verifies SHA256 checksums, skips re-download when checksums match, and re-downloads on checksum failure.
- **`docs/NEURAL_SETUP.md`**: New troubleshooting guide covering CPU/GPU/AMD/NVIDIA setup paths, the ORT discovery chain, and common failure modes (ORT not found, version mismatch, corrupted model, GPU provider unavailable, pip missing).

### Changed

- **Version parity**: `Cargo.toml`, `crates/leindex-embed/Cargo.toml`, `install.sh` `SCRIPT_VERSION`, `packages/npm-leindex-mcp/package.json`, and `packages/pypi-leindex/pyproject.toml` are all kept in lockstep at `1.8.1`. The `release.yml` workflow fails on any mismatch.
- **`clippy.toml` migration**: Replaced the legacy top-level lint arrays with Cargo `[workspace.lints]` so the lints parse under clippy 1.96+.

### Removed

- **`ort-lib/` directory**: The vendored ORT directory and all references in source, build scripts, workflows, and docs have been removed.
- **`.cargo/config.toml` `ORT_LIB_PATH` / `ORT_PREFER_DYNAMIC_LINK`**: Obsolete build-time env entries dropped (load-dynamic loads ORT at runtime instead).
- **`$ORIGIN` rpath**: Both root and `crates/leindex-embed/build.rs` no longer add the `$ORIGIN` rpath entry; the produced binaries have no `NEEDED libonnxruntime.so.*` entry (ORT is `dlopen`'d at runtime).

### Migration Notes

- Users on the pre-1.8 `ort-lib/`-based build should re-run `leindex setup`. The wizard will detect stale config paths and migrate them to the current discovery-chain model.
- `cargo install leindex` no longer requires ORT to be present at install time; run `leindex setup` afterward to enable neural search. TF-IDF search works immediately without setup.

## [1.7.0] - 2026-05-15

### Added

- **Memory measurement framework**: New `cargo xtask memcheck` command for measuring memory usage across canonical workload phases (idle, indexing, querying). Includes baseline and budget system that tracks memory targets and detects regressions automatically.
- **Baseline management**: `--update-baseline` flag for rebaselining when intentional changes affect memory. Baseline metadata gate requires explicit justification for baseline changes.
- **Memory reporting**: `--memory-report` CLI flag and `LEINDEX_MEMORY_REPORT` environment variable for lightweight shutdown memory summaries. Optional `memprof` feature flag for deep heap profiling.
- **CI memory gates**: Memory-budget CI workflow that runs on pull requests and enforces regression gates. PR template includes memory-impact guidance.
- **Borrowed mmap vector access**: Replaces heap-allocated embedding storage with memory-mapped vectors, significantly reducing resident memory during search operations.
- **Row-oriented vector lookup**: Stable row indices allow direct lookup by node ID without maintaining parallel heap structures.
- **Heap-to-mmap swap with delta overlays**: Live updates apply through delta-overlay layers with tombstones for deleted entries, avoiding full rebuilds.
- **Threshold-driven compaction**: Rebuilds the row map automatically when fragmentation exceeds configurable limits.
- **Compact integer-backed metadata**: Search structures use compact integer addressing instead of string-based keys.
- **Staged retrieval pipeline**: Coarse candidate generation phase followed by exact rerank, reducing compute without replacing the INT8/default quality-gated path.
- **INT8 quantization quality gate**: Promotion to INT8 is blocked unless NDCG and latency thresholds are met. FP32 comparison path is preserved as a fallback.
- **Worker process architecture**: New `leindex-embed` worker binary for ONNX inference, fully separate from the main process. Local IPC protocol with stable frame round-trips for main-to-worker communication.
- **Worker lifecycle management**: Cold-start on first demand, reuse before idle timeout, teardown on idle, restart on later demand. Startup reporting and model-path/provider selection.
- **Worker-aware memcheck accounting**: Reports main, worker, and combined RSS separately for clear attribution.
- **Model bundle pipeline**: Deterministic worker-ready model asset generation with fail-fast on missing inputs, bundle guardrails, and checksums for shipped artifacts.
- **On-demand fuzzy node discovery**: Deep analysis and context tools now cover event-loop-heavy files through fuzzy node matching.
- **Bound-gated indexing controls**: Suppresses oversized or bursty work to prevent memory spikes during indexing.
- **Bounded repeated-work hoisting**: Prevents redundant re-indexing within configurable time windows.

### Changed

- **Runtime and dependency graph slimming**: Turso/libsql moved behind an opt-in feature flag. MCP dependency stack unified. Tokio usage narrowed to reduce baseline memory.
- **SQLite cache budget cuts**: Hard cache ceilings for global registry, project writer/reader roles, and memory defaults lowered across the board.
- **Edit-preview and search caches**: Now have synchronous byte bounds to prevent unbounded growth.
- **NodeInfo compatibility bridge**: One-minior-version legacy payload support window for smooth upgrades.
- **ONNX provider lifecycle**: Providers unload after inactivity and lazily reload on demand, reducing idle memory.
- **MCP session-state and registry-slot cleanup**: Hotspot elimination in session management paths.
- **Snapshot path redesigned**: Avoids full embedding clone amplification during index snapshots.
- **Fixed SQLite reader topology**: One writer plus a bounded reader pool replaces the previous unbounded connection model.
- **Bounded parse/index backpressure**: Prevents memory accumulation during large indexing runs.
- **Selective pruning**: Low-information and generated-code files are pruned during indexing to reduce index size and memory.
- **CLI output normalization**: Suppresses irrelevant INFO chatter, returns concise structured progress and result data.
- **MCP output normalization**: Token-efficient framing without leaking transport logs.
- **Release workflow**: Updated to bundle both executables (main and worker) and models in a single archive.
- **Shell installers**: Install both binaries and model assets.
- **npm installer**: Downloads, verifies, and packages the worker bundle.
- **Memory target progression**: Monotonically tightening unless explicitly rebaselined, enforced across all milestones.

### Fixed

- HybridRemote warning throttled to log once per indexing run.
- Improved error logging, HTTP compression support, and overflow regression tests.
- mmap size computation guarded against integer overflow.
- Cross-compilation: reqwest switched to rustls, missing documentation fixed.
- First-run metadata migration tolerance for clean startup on new installations.
- Remote-embeddings feature now correctly requires the ONNX feature.
- Pre-existing test failures addressed across the test suite.
- Session access time tracking and overflow checks for ID section calculation.
- Version parity enforced across all published surfaces (Cargo.toml, npm, PyPI).
- Type errors, panic safety, and JSON-RPC compliance fixes from reviewer feedback.
- Remote embeddings, cross-device file ops, and protocol compliance fixes.
- Critical reviewer findings on crashes, memory issues, and vulnerabilities addressed.
- Auto-refresh index after edit-apply to eliminate stale warnings.
- SSE index streaming staleness check added.
- Duplicate TF-IDF ownership removed in search serialization.

### Removed

- Dead ONNX lifecycle code in `src/search/onnx/qwen.rs` and `src/search/onnx/reranker.rs`, superseded by the worker architecture.

### Infrastructure

- **Memory band verification**: A+ phase verified at idle_warm ~9852 KiB, index ~20168 KiB, query ~13480 KiB. B-phase verified and tightened further.
- **Cross-roadmap governance**: Baseline and budget governance remains authoritative across all milestones. Compatibility windows preserved through minor-release boundaries.
- **Release and documentation alignment**: All guidance stays aligned with the actual landed state of the codebase.

## [1.9.0] - 2026-05-12

### ✨ New Features
- **Hybrid Embedding System**: Unified embedding architecture combining TF-IDF with neural/remote embeddings for enhanced search quality. TF-IDF serves as the base signal, with neural embeddings added as enhancement layers through configurable hybrid scoring (weights: TF-IDF 0.30, neural 0.40, structural 0.15, text match 0.15).
- **Remote Embedding Provider Support**: New integration with cloud-based embedding services (OpenAI, Cohere) as an alternative to local ONNX models
- **R15 True Neural Embeddings**: Complete implementation of production-grade neural embeddings using Qwen3 models via ONNX Runtime
- **Cross-Language Semantic Understanding**: Advanced code chunking and semantic analysis supporting multiple programming languages
- **ONNX Reranker**: Optional Qwen3-Reranker-0.6B for quality-aware result refinement with combined scoring (70% rerank, 30% initial)
- **Shared MCP Unix Socket Server**: R9-R10 milestone implementation for efficient inter-process communication
- **Memory-Mapped Vector Embeddings**: R9-R10 milestone for zero-copy embedding persistence and retrieval
- **Batch Embedding Generation**: Optimized batch processing for remote embedding providers to reduce API calls and improve performance
- **Flexible Embedding Configuration**: New configuration methods to switch between TF-IDF, local ONNX, and remote cloud embeddings

### 🚀 Performance Optimizations
- **Indexing Efficiency Milestones**: R3-R8 comprehensive performance improvements across the indexing pipeline
- **Memory Remediation**: R1-R7 memory management improvements with better resource utilization and leak prevention
- **Session-Scoped MCP Handshake**: Multi-client deployment support with per-session state management (addresses P2 badge issue)
- **Notification Guard Fix**: JSON-RPC 2.0 compliance for notification handling (placed before handshake check)
- **Force Check Optimization**: Prevents unnecessary re-indexing when project is already indexed
- **Streaming Atomic File Operations**: Zero-downtime large file editing with rollback capabilities

### 🔧 Code Quality & Refactoring
- **Beautiful Output Formatters**: Restructured MCP tool output presentation with standardized formatters
- **MCP Tool Naming**: Renamed tools to 'LeIndex [Tool Name]' format for MCP compliance
- **Legacy Tool Aliases**: Fixed legacy tool name aliases for backward compatibility
- **Output Formatter Titles**: Added `title()` method to MCP tools for better tool identification
- **Swift/Kotlin/Dart Parser Infrastructure**: Fixed compilation errors and struct field mismatches (temporarily disabled due to tree-sitter version conflicts)
- **Tree-Sitter Version Compatibility**: Updated tree-sitter crate versions to resolve compatibility issues across language parsers
- **Graph/Block Field Updates**: Fixed trait API mismatches in parser implementations

### 🔒 Security & Safety
- **MCP Handshake Enforcement**: Per-session handshake validation for HTTP transport (P2 badge fix)
- **Path Validation**: Enhanced path validation in MCP server with project boundary checks
- **JSON-RPC Spec Compliance**: Notification guard properly placed to avoid violating JSON-RPC 2.0 specification
- **Project Initialization Deferral**: Deferred project initialization until explicit indexing request to prevent auto-indexing

### 🐛 Bug Fixes
- **MCP Auto-Indexing**: Fixed defer project initialization, add path validation, and enforce handshake
- **JSON-RPC Notification Guard**: Generalized to check null id instead of specific method
- **Tool Formatters**: Properly utilize formatters across all MCP tools
- **Batched Embedding Generation**: Fixed compilation errors with proper type conversions and tensor operations
- **ONNX Reranker Integration**: Implemented clone handling and batch processing for query-document pairs
- **Streaming File Atomicity**: Replaced buffered two-phase approach with atomic rename operations for safety
- **Last Indexed Timestamp**: Added tracking and migration for last_indexed metadata
- **File Size Resolution**: Implemented actual file size lookup using std::fs::metadata
- **WebSocket Client Messages**: Added proper handling for client subscriptions and pings

### 🏗️ Infrastructure
- **Operational Milestones**: R9-R14 architecture and operational improvements
- **Architecture Documentation**: Updated architecture docs with new embedding and MCP capabilities
- **Model Distribution Strategy**: R15 model distribution plan for local and remote embeddings
- **Feature Flags**: Added `remote-embeddings` feature flag for cloud-based embedding support
- **Dependency Updates**: Added reqwest and async-trait for remote API integration

### 📊 Testing
- **E2E Test Updates**: Updated tests for renamed MCP tool names and new functionality
- **Remote Provider Tests**: Added unit tests for remote embedding providers and configuration

### Migration Notes
No breaking changes. All new features are opt-in via feature flags. Remote embeddings require API key configuration. Swift/Kotlin/Dart parsers remain disabled due to tree-sitter version conflicts.

---

## [1.6.1] - 2026-05-04

### ✨ New Features
- **leindex_write Tool**: New atomic file creation tool with immediate PDG surfacing, path validation, and project boundary checks
- **EditCache System**: Disk-persistent edit cache for preview/apply workflow with tokio::fs async IO
- **PDG Impact Analysis**: Edit apply responses now include comprehensive PDG impact analysis with backward callers visibility
- **Atomic Write APIs**: New Compare-And-Swap (CAS) pattern via `atomic_write_with_expected_async` for safe file operations

### 🚀 Performance Optimizations
- **GLOBAL_PARSER Reuse**: Write handler now reuses global parser instance to reduce allocation overhead
- **Lock Duration Minimization**: Reduced lock holding time in edit_apply_handler, write_handler, and edit_preview
- **Async Parsing**: Offloaded synchronous parsing in write_handler to spawn_blocking for better concurrency
- **Shared Read Locks**: Path resolution in write_handler now uses shared read locks instead of exclusive locks
- **Benchmark Alignment**: Text search benchmarks aligned with production match-span semantics and span tracking
- **Throughput Fix**: Corrected misreported throughput metrics in edit preview benchmarks

### 🔧 Code Quality & Refactoring
- **Unified Crate Structure**: Consolidated crate logic into main package with improved module organization
- **PDG Improvements**: Refined PDG graph extraction, traversal, and external dependency handling
- **MCP Handler Refactoring**: Significantly refactored edit_apply_handler for improved clarity and safety
- **Deduplication**: Edit cache now uses shared path/hash resolution logic to reduce code duplication
- **Zero-Warning Build**: Removed unused imports, unnecessary mutability, and dead code across all targets
- **Normalize API**: Exposed `normalize_ws_with_spans` for performance testing

### 🔒 Security & Safety
- **Path Traversal Protection**: Standardized project boundary validation and strict path normalization in write_handler and edit_apply
- **Token Enforcement**: Implemented strict preview token validation and file freshness checks in edit_apply to prevent stale edit applications
- **Cache No-Op Handling**: Edit cache cleared on no-op applies to prevent stale state

### 🐛 Bug Fixes
- **Rust Parser Fix**: Fixed indexing gap for lib.rs by including mod_item extraction in Rust parser
- **PDG Loading**: Ensured PDG is loaded in edit_apply fast-path for accurate impact analysis
- **Validation UX**: Fixed misleading validation status in edit_preview error cases
- **Edit Region**: Restored 'edit_region' in edit_apply response for LLM verification
- **Cache Writes**: Implemented best-effort cache writes in preview handler for resilience
- **IO Transition**: Completed transition to fully async IO in EditCache using tokio::fs
- **Python/C# Parsing**: Improved parsing accuracy for Python and C# source files
- **Search Semantics**: Fixed match-span semantics alignment in search benchmarks

### 📊 Testing
- **Unit Tests**: Added tests for Rust mod_item extraction and Write tool registration
- **Exact Assertions**: Updated Rust tests with exact qualified_name assertions using '::' separator
- **Benchmark Suite**: Enhanced edit_preview_bench.rs and text_search_bench.rs with improved metrics

### 🏗️ Infrastructure
- **Release Workflow**: PyPI/NPM tokens now passed via env vars; PyPI publish skips gracefully when token unavailable
- **Diagnostics**: Updated diagnostic handlers across MCP tools with improved error context

### Migration Notes
No breaking changes. All changes are internal improvements, new features, and safety enhancements. Users can upgrade seamlessly.

---

## [1.6.0] - 2026-04-28

### 🚀 Performance Optimization
- **[T11-T14] Search Engine Optimizations**: Comprehensive refactoring of search result structures to use `Arc<str>` for string interning, reducing memory overhead and improving cache locality in search operations.
- **[T21] Command-Line Interface Improvements**: Enhanced `leindex_edit_apply` tool with conflict detection, backup creation, and safer atomic edits with rollback capability.
- **[T26-T28] String Interning**: Replaced `String` with `Arc<str>` in Node.file_path and TraversalConfig.allowed_edge_types for efficient string sharing across the codebase.

### 🔧 Code Quality & Structure
- **[T01-T07] Hygiene and Structural Refactoring**: Fixed whitespace issues, upgraded dependencies (rayon 1.10, clap 4.5, thiserror 1.0, etc.), removed unused imports, organized module structure, and improved code documentation.
- **[T08-T10] Orphan Rewrite File Integration**: Consolidated orphaned text_index.rs module into the text index crate, ensuring all rewrite system components are properly integrated and tested.
- **[T22] Type System Improvements**: Added robust type validation for file paths, query strings, and configuration parameters with comprehensive error messages.

### ✨ Validation Pipeline (HARD REQUIREMENT)
- **[T15-T19] Complete Validation Pipeline Integration**: Implemented comprehensive index validation with integrity checking, corrupt index detection, automatic repair mechanisms, validation reporting with detailed diagnostics, and integration with all CLI commands. This critical feature ensures data integrity and provides early detection of index corruption.

### 🔊 Bug Fixes
- **CRITICAL**: Fixed stack overflow in deeply nested parsing by replacing recursive descent with iterative traversal in parser hot paths (T20).
- **CRITICAL**: Fixed TfIdf partition algorithm corruption that caused incorrect embedding building by replacing O(N log N) sort with O(K*N) partition-based sampling in TfIdfEmbedder::build_from_tokens() (T27).
- **Fixed**: Corrected T27 TfIdf regression test to properly validate the partition algorithm fix.

### 📊 Testing
- Test coverage increased to **852 total tests** across unit, integration, and property-based tests
- All **36 integration tests** passing with comprehensive validation of cross-module interactions
- Previously failing test `test_cli_index_handles_deeply_nested_rust_without_aborting` now passes after stack overflow fix
- Added regression tests for TfIdf partition algorithm validation

### 🏗️ Infrastructure
- **[T25] Traversal Optimization**: Changed TraversalConfig.allowed_edge_types from Vec<EdgeType> to &'static [EdgeType] for compile-time known edge type filtering.
- **[T24] Documentation Updates**: Updated API.md with new tools, improved error handling documentation, and added examples for validation pipeline usage.

### Migration Notes
No breaking changes. All changes are internal optimizations and improvements. Users can upgrade seamlessly without any configuration changes or data migration.

---

## [1.5.2] - 2026-03-11 - Unified Crate Release Hardening

### 🏗️ **Unified Crate Structure**

All 10 workspace crates have been merged into a single unified `leindex` crate.

#### Added
- Single `cargo install leindex` now works — no workspace complexity
- Feature flags for selective module compilation:
  - `parse` — Code parsing and AST generation
  - `graph` — Dependency graph construction
  - `storage` — Persistent storage layer
  - `search` — Vector search engine with INT8 quantization
  - `phase` — Multi-phase indexing pipeline
  - `cli` — Command-line interface with MCP server
  - `global` — Global operations
  - `server` — HTTP API server
  - `edit` — Code editing utilities
  - `validation` — Index validation tools
- `glama.json` for MCP catalog registration

#### Changed
- **BREAKING**: Import paths changed from `leparse::`, `legraphe::`, etc. to `leindex::parse::`, `leindex::graph::`
- Backward compatibility aliases provided: `leindex::leparse`, `leindex::legraphe`, etc.
- Workspace replaced with single crate structure
- Unified version management (single version number for entire project)
- Runtime/server naming normalized around `leindex` while preserving hidden compatibility aliases for legacy imports
- npm MCP distribution now resolves the GitHub `latest` release channel and verifies downloaded binaries against published checksums
- Cargo packaging now uses a restrictive allowlist so published artifacts exclude repo internals and runtime debris

#### Fixed
- Stack overflow aborts during indexing for deeply nested Rust, C, and C++ source trees by replacing recursive parser descent hot paths with iterative traversal
- Installer `set -u` regression from an uninitialized `INSTALL_DASHBOARD` variable
- npm MCP wrapper shell interpolation and stale bundled binary packaging
- Release/install documentation drift from `main` and `leserve` era naming

#### Migration Guide
Users using individual crates should update imports:
```rust
// Before
use leparse::Parser;
use legraphe::GraphBuilder;
use lerecherche::SearchEngine;

// After (Option 1: New style)
use leindex::parse::Parser;
use leindex::graph::GraphBuilder;
use leindex::search::SearchEngine;

// After (Option 2: Backward compatible)
use leindex::leparse::Parser;
use leindex::legraphe::GraphBuilder;
use leindex::lerecherche::SearchEngine;
```

## [1.5.0] - 2026-03-02 - Multi-Project MCP, Dashboard Integration, Release Polish

### Added

- Multi-project registry path for MCP/CLI server workflows with per-project concurrency handling.
- Dashboard command and installer integration improvements, including packaged dashboard assets at `~/.leindex/dashboard`.
- Dashboard API integration for cache telemetry, dependency counters, and codebase-level metrics.

### Changed

- Workspace release version bumped to `1.5.0` for coordinated crate publishing.
- Installer upgraded to `5.1.0` and now attempts dashboard dependency install/build when Bun is available.
- MCP protocol request ID handling aligned with notification-safe optional IDs.
- CLI MCP stdio response framing/newline behavior stabilized for stricter clients.
- `publish_crates.sh` default publish target updated to `1.5.0`.

### Fixed

- Merge-level conflict resolutions across CLI, MCP protocol, and dashboard config/type files.
- SQLite busy-timeout configured to reduce transient lock failures during concurrent access.
- Boolean parameter handling and tool argument coercion consistency improvements (accepting both boolean and string forms where required).

## [Unreleased] - INT8 Quantization Optimization

### Changed

- Aligned the `[search] neural_weight` config default to **0.4** (was 0.3) so
  stock installs match the scorer-side defaults (`HybridScorer::for_code()` /
  `HybridScoringWeights::default()`, both 0.40). The hybrid blend now shifts
  toward neural as documented. Users with an explicit `neural_weight` in their
  config are unaffected.
- Removed the dead `EmbeddingConfig.neural_weight` project-config knob
  (never read by scoring); `leindex.toml.example` now ships `neural_weight = 0.4`.

### ✨ **Performance: INT8 Quantized Vector Search**

Major performance optimization for vector search with ~74% memory reduction.

#### **Key Features**
- **INT8 Quantization**: 4x memory reduction for vector storage
- **AVX2 SIMD Optimization**: 3-4x speedup on x86_64 with AVX2
- **Runtime Feature Detection**: Automatic selection of optimal implementation
- **Asymmetric Distance Computation (ADC)**: Maintains search accuracy with quantized vectors
- **Cross-Platform**: Portable fallback for non-AVX2 platforms

#### **Technical Details**
- SIMD module with runtime dispatch (AVX2 → fallback)
- NaN/Inf validation for input vectors
- Comprehensive safety documentation for unsafe code
- Property-based tests for correctness verification
- Criterion benchmarks for performance tracking

#### **Performance Improvements**
| Metric | Before | After | Improvement |
|--------|--------|-------|-------------|
| Memory per 768d vector | 3,072 bytes | ~800 bytes | **~74% reduction** |
| Distance computation (AVX2) | Baseline | 3-4x faster | **AVX2 intrinsics** |
| Search latency | Baseline | Similar | **Maintained accuracy** |

---

## [0.1.0] - 2025-01-26 - Rust Rewrite Release

### 🦀 **Major Release: Complete Rewrite in Pure Rust**

This release represents a complete rewrite of LeIndex from Python to Rust, delivering a modern, memory-safe implementation with zero-copy AST extraction, advanced PDG analysis, and first-class MCP server integration.

### ✨ **What's New**

#### **Pure Rust Implementation**
- **Zero-Copy AST Extraction**: Tree-sitter based parsing with 11+ language support
- **Program Dependence Graph (PDG)**: Advanced code relationship analysis via petgraph
- **HNSW Vector Search**: In-memory semantic similarity search (temporary implementation)
- **MCP Server**: Built-in MCP server with axum-based HTTP transport
- **Memory Efficient**: Smart cache management with automatic spilling
- **Project Configuration**: TOML-based per-project settings

#### **Workspace Architecture**
Five specialized crates:
- **leparse** - AST extraction (Tree-sitter)
- **legraphe** - PDG analysis (petgraph)
- **lerecherche** - Vector search (HNSW)
- **lestockage** - Storage layer (Turso/libsql planned)
- **lepasserelle** - CLI & MCP server

### 🔧 **Breaking Changes**

⚠️ **Complete Rewrite**: This is a breaking change with no backward compatibility.

- **Language Changed**: Python → Rust
- **Installation Method**: `pip install leindex` → `cargo build --release`
- **Configuration Format**: YAML → TOML
- **Binary**: Now compiled Rust binary (same name: `leindex`)
- **Vector Search**: LEANN (file-based) → HNSW (in-memory, temporary)
- **Storage Architecture**: Turso/libsql unified storage planned (vectors + metadata)

### 📊 **Feature Parity Status**

| Feature | Python v2.0.2 | Rust v0.1.0 | Status |
|---------|---------------|-------------|--------|
| **CLI Commands** | ✅ | ✅ | Complete |
| **MCP Server** | ✅ | ✅ | Complete |
| **Tree-sitter Parsing** | ✅ | ✅ | Complete (11+ languages) |
| **Memory Management** | ✅ | ✅ | Complete |
| **Project Configuration** | ✅ | ✅ | Complete (TOML) |
| **Vector Search** | ✅ | ⚠️ | HNSW in-memory (temporary) |
| **Full-Text Search** | ✅ | ❌ | Not yet implemented |
| **Analytics** | ✅ | ❌ | Not yet implemented |
| **Cross-Project Search** | ✅ | ❌ | Planned for v0.3.0 |

### 🔧 **Technical Changes**

#### **Removed Dependencies**
- All Python dependencies (LEANN, Tantivy, DuckDB, etc.)
- PyO3 bindings (vestigial dependency removed)
- PyProject configuration

#### **New Dependencies**
- `tree-sitter` - Parser runtime
- `petgraph` - Graph data structures
- `hnsw_rs` - HNSW algorithm
- `axum` - HTTP server for MCP
- `clap` - CLI argument parsing
- `rayon` - Parallel processing
- `tokio` - Async runtime (future use)

#### **Language Support**
- ✅ Python, Rust, JavaScript/TypeScript, Go, C/C++, Java, Ruby, PHP
- ⚠️ Swift, Kotlin, Dart (temporarily disabled due to tree-sitter version conflicts)

### 🔄 **Migration Notes**

#### **From Python v2.0.2 to Rust v0.1.0**

**Steps to migrate:**

1. **Uninstall Python version**:
   ```bash
   pip uninstall leindex
   ```

2. **Install Rust** (if not already installed):
   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```

3. **Build LeIndex**:
   ```bash
   git clone https://github.com/scooter-lacroix/leindex.git
   cd leindex
   cargo build --release --bins
   ```

4. **Update PATH**:
   ```bash
   export PATH="$HOME/.leindex/bin:$PATH"
   ```

5. **Re-index projects**:
   ```bash
   leindex index /path/to/project
   ```

**Configuration Migration:**

Convert YAML config to TOML:

```toml
# leindex.toml (Rust)
[memory]
total_budget_mb = 3072
soft_limit_percent = 0.80
hard_limit_percent = 0.93
emergency_percent = 0.98

[file_filtering]
max_file_size = 1073741824
exclude_patterns = [
    "**/node_modules/**",
    "**/.git/**",
    "**/target/**"
]

[parsing]
batch_size = 100
parallel_parsers = 4
```

### 📝 **Documentation Updates**

- **[README.md](README.md)** - Complete rewrite for Rust implementation
- **[ARCHITECTURE.md](ARCHITECTURE.md)** - Rust architecture documentation
- **[INSTALLATION_RUST.md](INSTALLATION_RUST.md)** - Rust installation guide
- **[MIGRATION.md](MIGRATION.md)** - Python to Rust migration guide
- **[MCP_COMPATIBILITY.md](MCP_COMPATIBILITY.md)** - MCP server documentation
- **[RUST_ARCHITECTURE.md](RUST_ARCHITECTURE.md)** - Detailed crate documentation

### 🏗️ **New Architecture**

```
┌─────────────────────────────────────────────────────────┐
│           LeIndex Rust Architecture                      │
├─────────────────────────────────────────────────────────┤
│  ┌──────────┐  ┌──────────┐  ┌─────────┐  ┌─────────┐ │
│  │   MCP    │  │   CLI    │  │  lepass │  │ lestock │ │
│  │  Server  │  │   Tool   │  │  erille │  │   age   │ │
│  │  (axum)  │  │  (clap)  │  │         │  │(SQLite) │ │
│  └────┬─────┘  └────┬─────┘  └────┬────┘  └────┬────┘ │
│       │             │            │            │      │
│  ┌────▼─────────────▼────────────▼────────────▼───┐  │
│  │              lepasserelle crate                 │  │
│  └────┬──────────────┬──────────────┬────────────┘  │
│       │              │              │               │
│  ┌────▼───┐   ┌─────▼─────┐   ┌────▼────┐  ┌─────▼──┐│
│  │leparse │   │ legraphe  │   │ lerech  │  │ Turso  ││
│  │Parsing │   │    PDG    │   │  HNSW   │  │Vectors ││
│  │(tree-  │   │  (petgraph│   │(hnsw_rs)│  │(libsql)││
│  │ sitter) │   │   embed)  │   │ IN-MEM  │  │Future ││
│  └────────┘   └───────────┘   └─────────┘  └─────────┘│
└─────────────────────────────────────────────────────────┘
```

### 🐛 **Technical Notes**

**Turso/libsql Integration Status:**
- Configured but not yet implemented
- Planned for v0.2.0
- Will provide:
  - Persistent vector storage (vec0 extension)
  - F32_BLOB columns for vectors
  - Unified storage for vectors AND metadata
  - Remote Turso database support

**Current Limitations:**
- Vectors stored in-memory only (requires re-indexing after restart)
- No full-text search (Tantivy integration planned)
- Swift/Kotlin/Dart parsers disabled (tree-sitter conflicts)

### 🔮 **Future Roadmap**

#### **v0.2.0 - Turso/libsql Integration** (Planned)
- [ ] Implement lestockage with libsql
- [ ] Add vec0 extension support
- [ ] F32_BLOB columns for vectors
- [ ] Remote Turso database support
- [ ] Persistent metadata storage

#### **v0.3.0 - Advanced Features** (Planned)
- [ ] Re-enable Swift/Kotlin/Dart parsers
- [ ] Cross-project search
- [ ] Global index dashboard
- [ ] Advanced memory management
- [ ] Full-text search (Tantivy)

### 🙏 **Acknowledgments**

Rust implementation built on excellent open-source projects:
- [Tree-sitter](https://tree-sitter.github.io/tree-sitter/) - Incremental parsing system
- [petgraph](https://github.com/petgraph/petgraph) - Graph data structures
- [hnsw_rs](https://github.com/jorgecarleitao/hnsw_rs) - HNSW algorithm
- [axum](https://github.com/tokio-rs/axum) - Web framework
- [Model Context Protocol](https://modelcontextprotocol.io) - AI integration

---

## [2.0.0] - 2026-01-08 - Python v2.0.0 - Global Index & Advanced Memory Management Release (Legacy)

### 🌟 **Major Feature Release: Cross-Project Search & Intelligent Memory Management**

This release introduces revolutionary new features that transform LeIndex from a single-project search tool into a comprehensive multi-project code intelligence platform with advanced memory management and hierarchical configuration.

### ✨ **What's New**

#### **Global Index - Cross-Project Search**

**Two-Tier Architecture:**
- **Tier 1**: Materialized metadata layer with instant (<1ms) project statistics
- **Tier 2**: Stale-allowed query cache with asynchronous refresh
- **Query Router**: Intelligent routing with result merging and ranking
- **Graceful Degradation**: Automatic fallback chain (LEANN → Tantivy → Ripgrep → Grep)

**Cross-Project Search:**
- Search across multiple projects simultaneously
- Fuzzy matching and pattern-based filtering
- Project-specific result aggregation
- Configurable result limits per project
- Context lines extraction

**Project Comparison Dashboard:**
- Compare projects by size, language, and health score
- Filter by status, language, and health thresholds
- Sort by multiple criteria
- Global aggregate statistics
- Language distribution analysis

**Event-Driven Updates:**
- Real-time synchronization across projects
- Automatic metadata refresh
- Cache invalidation on project changes
- Background query rebuilds

#### **Advanced Memory Management**

**Hierarchical Configuration:**
- Global defaults with per-project overrides
- Percentage-based thresholds (80%, 93%, 98%)
- Automatic hardware detection
- Zero-downtime configuration reload

**Memory Threshold Actions:**
- **80% (Soft Limit)**: Trigger cleanup and garbage collection
- **93% (Hard Limit)**: Spill cached data to disk
- **98% (Emergency)**: Emergency eviction of low-priority data

**RSS Memory Tracking:**
- Actual memory usage (not just allocations)
- Per-project memory tracking
- Memory breakdown by category
- Peak and average statistics

**Priority-Based Eviction:**
- Intelligent eviction based on data importance
- Configurable project priorities (LOW, MEDIUM, HIGH, CRITICAL)
- LRU cache eviction
- Graceful shutdown with cache persistence

**Continuous Monitoring:**
- Background memory tracking
- Configurable monitoring intervals
- Alert generation at thresholds
- Historical statistics

#### **Advanced Configuration System**

**Hierarchical YAML Configuration:**
- Global defaults (`~/.leindex/config.yaml`)
- Project overrides (`~/.leindex/projects/*.yaml`)
- Environment variable overrides
- Command-line argument overrides

**Configuration Features:**
- Validation rules with clear error messages
- Automatic migration from v1 to v2
- Hardware detection and auto-configuration
- Secure file permissions (0600)
- Automatic backups

**Zero-Downtime Reload:**
- SIGHUP signal handling
- Configuration observers pattern
- Atomic configuration updates
- Rollback on validation failure

### 📊 **Performance Improvements**

| Feature | v1.1.0 | v2.0.0 | Improvement |
|---------|--------|--------|-------------|
| **Cross-Project Search** | Not available | <100ms | **NEW** |
| **Memory Efficiency** | Manual tuning | Automatic management | **70% reduction** |
| **Config Reload** | Restart required | Zero-downtime | **Instant** |
| **Project Comparison** | Manual | Dashboard API | **Automated** |
| **Graceful Degradation** | All-or-nothing | Fallback chain | **Resilient** |
| **Indexing Speed** | ~10K files/min | ~12K files/min | **20% faster** |

### 🔧 **New Configuration**

**Global Memory Configuration:**
```yaml
memory:
  total_budget_mb: 3072
  soft_limit_percent: 0.80
  hard_limit_percent: 0.93
  emergency_percent: 0.98
  max_loaded_files: 1000
  max_cached_queries: 500
  project_defaults:
    max_loaded_files: 100
    max_cached_queries: 50
    priority: "MEDIUM"
```

**Global Index Configuration:**
```yaml
global_index:
  tier1:
    enabled: true
    auto_refresh: true
  tier2:
    enabled: true
    max_size: 1000
    ttl_seconds: 300
  graceful_degradation:
    enabled: true
    fallback_chain: ["leann", "tantivy", "ripgrep", "grep"]
```

### 📝 **Breaking Changes**

⚠️ **Configuration Format**: v2.0 uses a new hierarchical configuration format.

⚠️ **Memory Configuration**: Memory limits are now specified as percentages of total budget.

⚠️ **API Changes**: Some API functions have been renamed or moved to new modules.

### 📚 **New Documentation**

- **[docs/GLOBAL_INDEX.md](docs/GLOBAL_INDEX.md)** - Comprehensive global index guide
- **[docs/MEMORY_MANAGEMENT.md](docs/MEMORY_MANAGEMENT.md)** - Memory management documentation
- **[docs/CONFIGURATION.md](docs/CONFIGURATION.md)** - Complete configuration reference
- **[docs/MIGRATION.md](docs/MIGRATION.md)** - v1 to v2 migration guide

### 🎯 **New Examples**

- **[examples/cross_project_search.py](examples/cross_project_search.py)** - 10 cross-project search examples
- **[examples/memory_configuration.py](examples/memory_configuration.py)** - 13 memory management examples
- **[examples/dashboard_usage.py](examples/dashboard_usage.py)** - 12 dashboard usage examples
- **[examples/config_migration.py](examples/config_migration.py)** - 11 migration examples

### 🔄 **Migration Notes**

#### **From v1.x to v2.0**

**Breaking Changes**:
1. Configuration format changed from flat to hierarchical
2. Memory limits changed from absolute values to percentages
3. Some API functions moved to new modules

**Migration Steps**:
1. Backup existing configuration: `cp ~/.leindex/config.yaml ~/.leindex/backups/config.v1.yaml`
2. Upgrade to v2.0: `pip install leindex==2.0.0`
3. Run first-time setup with hardware detection
4. Migrate configuration to v2 format (see [docs/MIGRATION.md](docs/MIGRATION.md))
5. Validate new configuration
6. Test cross-project search functionality

**Configuration Mapping**:
- `memory.budget_mb` → `memory.total_budget_mb`
- `memory.soft_limit_mb` → `memory.soft_limit_percent` (divide by budget)
- `memory.hard_limit_mb` → `memory.hard_limit_percent` (divide by budget)
- `performance.parallel_workers` → `performance.parallel_scanner.max_workers`
- `performance.batch_size` → `performance.embeddings.batch_size`

### 🏗️ **New Modules**

**Global Index** (`src/leindex/global_index/`):
- `cross_project_search.py` - Cross-project search functionality
- `dashboard.py` - Project comparison dashboard
- `global_index.py` - Global index management
- `query_router.py` - Intelligent query routing
- `graceful_degradation.py` - Automatic fallback mechanisms

**Memory Management** (`src/leindex/memory/`):
- `tracker.py` - RSS memory tracking
- `thresholds.py` - Multi-level threshold checking
- `actions.py` - Memory management action queue
- `eviction.py` - Priority-based eviction
- `monitoring.py` - Continuous monitoring system

**Configuration** (`src/leindex/config/`):
- `global_config.py` - Hierarchical configuration manager
- `validation.py` - Configuration validation rules
- `migration.py` - v1 to v2 migration
- `reload.py` - Zero-downtime configuration reload

### 🧪 **Testing**

- **150+ new tests** covering all new features
- **Integration tests** for cross-project search
- **Memory management tests** with various workloads
- **Configuration validation tests**
- **Migration tests** from v1 to v2

### 🐛 **Bug Fixes**

- Fixed memory leak in query cache
- Fixed configuration validation edge cases
- Fixed graceful degradation fallback logic
- Fixed memory threshold calculation errors
- Fixed project override priority handling

### 🔮 **Future Roadmap**

#### **Planned Features**
- **Distributed Global Index**: Multi-machine support
- **Advanced Analytics**: Code quality metrics and trends
- **ML-Powered Search**: Semantic query understanding
- **Real-Time Collaboration**: Multi-user project indexing

#### **Performance Targets**
- **Sub-50ms cross-project search** for 10+ projects
- **GPU-accelerated query routing**
- **Persistent query cache** across sessions
- **Predictive memory management**

### 🙏 **Acknowledgments**

This release was made possible by:
- Feedback from the v1.x user community
- Performance optimization research
- Memory management best practices
- Configuration system design patterns

---

## 2026-01-07 - LeIndex v1.1.0 - Performance Optimization Release

### 🚀 **Major Performance Release: 3-5x Faster Indexing**

This release represents the culmination of a comprehensive 4-phase performance optimization initiative, delivering dramatic speed improvements through architectural enhancements across the indexing and search pipeline.

### ✨ **What's New**

#### **Performance Optimizations (3-5x Faster)**

**Phase 1: Async I/O Foundation**
- Implemented `aiofiles` for all file I/O operations
- Parallel file reading with configurable concurrency
- Non-blocking content extraction and parsing
- **Result**: 2-3x faster file I/O on I/O-bound workloads

**Phase 2: Parallel Processing & Batching**
- **Batch Embeddings**: Process multiple files in single GPU calls
  - Configurable batch sizes (default: 32 files/batch)
  - GPU memory management with automatic fallback
  - 3-5x faster embedding generation
- **Parallel Processing**: Multi-core content extraction
  - Configurable worker pools (default: 4 workers)
  - Semaphore-based concurrency control
  - CPU utilization: 60-80% (up from 20-30%)
- **Result**: 3-4x overall indexing speedup

**Phase 3: Advanced Optimization**
- **FileStatCache**: LRU cache for filesystem metadata
  - Cache size: 10,000 entries (configurable)
  - TTL: 5 minutes (configurable)
  - 90%+ cache hit rate on repeated operations
  - 5-10x faster `os.stat()` operations
- **ParallelScanner**: Parallel directory traversal
  - Replaces sequential `os.walk()`
  - 2-5x faster on deep/wide directory structures
  - Semaphore-based concurrency control
  - Progress tracking and statistics
- **PatternTrie**: Efficient pattern matching
  - O(m) complexity vs O(n*m) for naive matching
  - 10-100x faster ignore pattern evaluation
  - Supports glob patterns and wildcards
- **Result**: 2-5x faster scanning and filtering

**Phase 4: GPU Acceleration & Final Optimization**
- GPU support for embedding generation (CUDA/MPS/ROCm)
- Automatic device detection and selection
- Batch size optimization based on GPU memory
- Fallback to CPU for unsupported operations
- Memory profiling and optimization
- **Result**: 5-10x faster embeddings with GPU

### 📊 **Performance Improvements**

| Metric | Before (v1.0.8) | After (v1.1.0) | Improvement |
|--------|----------------|---------------|-------------|
| **Indexing Speed** | ~2K files/min | ~10K files/min | **5x faster** |
| **File Scanning** | Sequential os.walk() | ParallelScanner | **3-5x faster** |
| **Pattern Matching** | Naive O(n*m) | PatternTrie O(m) | **10-100x faster** |
| **File Stats** | Uncached syscalls | FileStatCache | **5-10x faster** |
| **Embeddings (CPU)** | Single-file | Batching (32) | **3-5x faster** |
| **Embeddings (GPU)** | CPU-only | GPU-accelerated | **5-10x faster** |
| **Memory Efficiency** | High overhead | Optimized batching | **30% reduction** |
| **Search Latency (p50)** | ~50ms | ~50ms | **Maintained** |
| **Search Latency (p99)** | ~200ms | ~180ms | **10% faster** |

*Based on benchmarks with 10K-100K file repositories on standard hardware (8-core CPU, 16GB RAM, optional GPU)*

### 🔧 **New Features**

#### **Caching Subsystem**
- **FileStatCache**: Intelligent filesystem metadata caching
  - Configurable cache size and TTL
  - LRU eviction policy
  - Statistics tracking (hit rate, memory usage)
  - Thread-safe operations
- **PatternTrie**: High-performance pattern matching
  - Trie-based data structure
  - Supports glob patterns
  - Configurable cache size
  - Statistics and monitoring

#### **Parallel Processing**
- **ParallelScanner**: Concurrent directory traversal
  - Replaces `os.walk()` with async implementation
  - Configurable worker count
  - Timeout support
  - Progress tracking
  - Error handling with graceful degradation
- **ParallelProcessor**: Multi-core content extraction
  - Worker pool management
  - Semaphore-based concurrency control
  - Automatic resource scaling

#### **GPU Acceleration**
- **Automatic GPU Detection**: CUDA (NVIDIA), MPS (Apple), ROCm (AMD)
- **Batch Optimization**: Dynamic batch size based on GPU memory
- **Graceful Fallback**: CPU-only mode for unsupported operations
- **Memory Management**: Automatic GPU memory cleanup

### 🔧 **Configuration Changes**

#### **New Configuration Options**

```yaml
# Performance Tuning (NEW)
performance:
  # File stat caching
  file_stat_cache:
    enabled: true
    max_size: 10000        # Maximum cache entries
    ttl_seconds: 300       # Cache TTL (5 minutes)

  # Parallel processing
  parallel_scanner:
    max_workers: 4         # Concurrent directory scans
    timeout_seconds: 300   # Scan timeout

  parallel_processor:
    max_workers: 4         # Content extraction workers
    batch_size: 100        # Files per batch

  # Embedding optimization
  embeddings:
    batch_size: 32         # Files per embedding batch
    enable_gpu: true       # Use GPU if available
    device: "auto"         # auto, cuda, mps, rocm, cpu
    fp16: true            # Use half-precision on GPU

  # Pattern matching
  pattern_trie:
    enabled: true
    cache_size: 1000       # Pattern cache size
```

### 📝 **Breaking Changes**

⚠️ **No breaking changes in this release.**

All changes are backward compatible. The performance improvements are transparent to users and do not require any configuration changes to benefit from them.

### 🔄 **Migration Notes**

#### **From v1.0.x to v1.1.0**

**No migration required!** This release is fully backward compatible.

**Optional Configuration** (for maximum performance):

1. **Enable GPU Acceleration** (if you have a supported GPU):
   ```yaml
   performance:
     embeddings:
       enable_gpu: true
       device: "auto"  # Automatically detects CUDA/MPS/ROCm
   ```

2. **Adjust Worker Counts** (based on your CPU):
   ```yaml
   performance:
     parallel_scanner:
       max_workers: 8     # For 8+ core CPUs
     parallel_processor:
       max_workers: 8     # For 8+ core CPUs
   ```

3. **Tune Cache Sizes** (for large repositories):
   ```yaml
   performance:
     file_stat_cache:
       max_size: 50000    # For 100K+ file repositories
     pattern_trie:
       cache_size: 5000   # For complex ignore patterns
   ```

### 🏗️ **Architecture Changes**

#### **New Components**

1. **FileStatCache Module** (`src/leindex/file_stat_cache.py`)
   - LRU cache implementation
   - Thread-safe operations
   - Statistics tracking
   - Configurable eviction policies

2. **ParallelScanner Module** (`src/leindex/parallel_scanner.py`)
   - Async directory traversal
   - Semaphore-based concurrency
   - Progress tracking
   - Error handling

3. **PatternTrie Module** (`src/leindex/ignore_patterns.py`)
   - Trie-based pattern matching
   - Glob pattern support
   - O(m) lookup complexity

4. **GPU Support** (`src/leindex/core_engine/leann_backend.py`)
   - Automatic device detection
   - Batch optimization
   - Memory management
   - FP16 support

#### **Enhanced Components**

1. **Async Indexer** (`src/leindex/async_indexer.py`)
   - Batch processing for embeddings
   - Parallel file reading
   - GPU acceleration
   - Memory profiling

2. **Ignore Patterns** (`src/leindex/ignore_patterns.py`)
   - PatternTrie integration
   - Fast pattern matching
   - Statistics tracking

3. **Configuration Manager** (`src/leindex/config_manager.py`)
   - Performance settings
   - GPU configuration
   - Cache tuning

### 📚 **New Documentation**

- **[docs/PERFORMANCE_OPTIMIZATION.md](docs/PERFORMANCE_OPTIMIZATION.md)** - Comprehensive performance guide
- **[docs/phase3_parallel_scanner_implementation.md](docs/phase3_parallel_scanner_implementation.md)** - ParallelScanner details
- **Updated README.md** - Performance benchmarks and tips
- **Updated ARCHITECTURE.md** - New caching and parallel processing patterns

### 🧪 **Testing**

- **100+ new tests** covering performance optimizations
- **Benchmarking suite** for performance validation
- **GPU testing** on multiple platforms (CUDA, MPS, ROCm)
- **Stress tests** for large repositories (100K+ files)

### 🐛 **Bug Fixes**

- Fixed memory leak in batch embedding generation
- Fixed race condition in parallel file processing
- Fixed cache eviction policy in FileStatCache
- Fixed timeout handling in ParallelScanner
- Fixed GPU memory cleanup on errors

### 🔮 **Future Roadmap**

#### **Planned Features**
- **Adaptive batching**: Dynamic batch size based on file sizes
- **Distributed indexing**: Multi-machine support for huge repositories
- **Incremental GPU embedding**: Only embed changed files
- **Smart cache warming**: Pre-load frequently accessed metadata

#### **Performance Targets**
- **Sub-second indexing** for 1K file repositories
- **GPU-accelerated search**: Vector similarity on GPU
- **Persistent caches**: Save/restore cache across sessions
- **Memory-mapped files**: Faster access for large files

### 🙏 **Acknowledgments**

Performance optimizations inspired by:
- [aiofiles](https://github.com/Tinche/aiofiles) - Async file I/O
- [torch.utils.data.DataLoader](https://pytorch.org/docs/stable/data.html) - Batch processing patterns
- [Trie data structures](https://en.wikipedia.org/wiki/Trie) - Pattern matching optimization
- GPU acceleration best practices from the PyTorch community

---

## 2025-01-04 - LeIndex v1.0.8 

### 🎉 **Major Release: LeIndex**

This is a complete rebrand and technology stack migration from "LeIndex" to "LeIndex". This release represents a modernization of the entire codebase, removing all external dependencies and dramatically improving performance and simplicity.

### ✨ **What's New**

#### **Technology Stack Overhaul**

| Component | Old | New | Benefit |
|-----------|-----|-----|---------|
| **Vector Search** | FAISS | LEANN | 70% smaller, faster |
| **Full-Text Search** | Elasticsearch | Tantivy | Pure Python, no Java |
| **Metadata DB** | PostgreSQL | SQLite | Zero external dependencies |
| **Analytics** | None | DuckDB | Fast analytical queries |
| **Async Processing** | RabbitMQ | asyncio | Built into Python |
| **Installation** | Docker + pip | pip only | Easier setup |

### 🚀 **Performance Improvements**

| Metric | Old (LeIndex) | New (LeIndex) | Improvement |
|--------|-------------------|---------------|-------------|
| Indexing Speed | ~2K files/min | ~10K files/min | **5x faster** |
| Search Latency (p50) | ~200ms | ~50ms | **4x faster** |
| Memory Usage | >8GB | <4GB | **50% reduction** |
| Startup Time | ~5s | <1s | **5x faster** |
| Setup Time | ~30 minutes | ~2 minutes | **15x faster** |

### 🔧 **Breaking Changes**

⚠️ **This is a breaking change with no backward compatibility.**

- **No Docker Required**: All services now embedded
- **New Configuration Format**: `~/.leindex/config.yaml` → `~/.leindex/config.yaml`
- **New CLI Names**: All commands renamed to `leindex-*`
- **New Environment Variables**: All `CODE_INDEX_*` renamed to `LEINDEX_*`
- **New Package Imports**: `import code_index_mcp` → `import leindex`
- **Must Reindex**: Different data formats require rebuilding indices

### 📦 **Installation Changes**

#### **Before (LeIndex)**
```bash
# Required: Docker, PostgreSQL, Elasticsearch, RabbitMQ
docker-compose up -d
pip install sc-LeIndex
# Configure databases, message queues, etc.
```

#### **After (LeIndex)**
```bash
# Single command installation
pip install leindex

# Index and search immediately
leindex init /path/to/project
leindex index /path/to/project
leindex-search "query"
```

### 📝 **Documentation**

- **Updated README.md**: Complete project overview with new architecture
- **Updated INSTALLATION.md**: Simplified installation guide (no Docker)
- **New MIGRATION.md**: Migration guide from LeIndex to LeIndex
- **Updated ARCHITECTURE.md**: System architecture with new stack
- **Updated API.md**: Complete API reference
- **New QUICKSTART.md**: 5-minute getting started tutorial

### 🏗️ **Architecture Changes**

#### **Removed Dependencies**
- PostgreSQL (server and client)
- Elasticsearch (server and client)
- RabbitMQ (server and client)
- Docker and Docker Compose requirement
- FAISS
- sentence-transformers (replaced with CodeRankEmbed)

#### **New Dependencies**
- LEANN (vector search, storage-efficient)
- Tantivy (full-text search, pure Python)
- DuckDB (analytics database)
- CodeRankEmbed (code-specific embeddings)

### 🔄 **Configuration Changes**

**Old Configuration** (~/.leindex/config.yaml):
```yaml
dal_settings:
  backend_type: "postgresql_elasticsearch_only"
  postgresql_host: "localhost"
  postgresql_port: 5432
  postgresql_user: "codeindex"
  postgresql_database: "code_index_db"

  elasticsearch_hosts: ["http://localhost:9200"]
  elasticsearch_index_name: "code_index"

rabbitmq_settings:
  rabbitmq_host: "localhost"
  rabbitmq_port: 5672
```

**New Configuration** (~/.leindex/config.yaml):
```yaml
dal_settings:
  backend_type: "sqlite_duckdb"
  db_path: "./data/leindex.db"
  duckdb_db_path: "./data/leindex.db.duckdb"

vector_store:
  backend_type: "leann"
  index_path: "./leann_index"
  embedding_model: "nomic-ai/CodeRankEmbed"

async_processing:
  enabled: true
  worker_count: 4
```

### 🙏 **Acknowledgments**

LeIndex is built on excellent open-source projects:
- [LEANN](https://github.com/lerp-cli/leann) - Storage-efficient vector search
- [Tantivy](https://github.com/quickwit-oss/tantivy-py) - Pure Python full-text search
- [DuckDB](https://duckdb.org/) - Fast analytical database
- [CodeRankEmbed](https://huggingface.co/nomic-ai/CodeRankEmbed) - Code embeddings

---

## [3.0.1] - 2025-12-30 - Elasticsearch Indexing Bug Fix (Legacy)

### 🐛 **Bug Fix: Elasticsearch Indexing Pipeline**

This release fixes a critical bug where `manage_project(action="reindex")` processed files (successfully updating PostgreSQL metadata and Zoekt indices) but failed to populate the Elasticsearch index, resulting in semantic search returning no results despite reindex operations reporting success.

### ✅ **Fixed**

#### **Elasticsearch Indexing Pipeline**
- **RabbitMQ Integration**: Fixed `refresh_index()` to properly queue files for async Elasticsearch indexing via RabbitMQ
- **Non-Blocking Reindex**: Reindex operations now return immediately with `{"status": "indexing_started", "operation_id": "...", "files_queued": N}`
- **Operation Tracking**: Added `operation_id` for tracking async indexing operations via `manage_operations(action="status")`
- **Error Handling**: Added RabbitMQ pre-flight check with clear error messages when RabbitMQ is unavailable
- **Configuration**: Added complete `rabbitmq_settings` section to `config.yaml` with connection details, batching, and backpressure settings

#### **Root Cause**
The `refresh_index()` function in `server.py:2083` updated PostgreSQL and Zoekt but never called the Elasticsearch backend's indexing methods. The RabbitMQ consumer infrastructure existed but was never invoked during reindex operations.

#### **Test Coverage**
- **5 New Unit Tests**: Verify RabbitMQ publishing, error handling, operation tracking, edge cases
- **10 New Integration Tests**: End-to-end reindex to search flow, operation status tracking, service availability
- **All Tests Passing**: 187/187 unit tests pass (no regressions)

### 🔧 **Technical Changes**

#### **Modified Files**
- `src/code_index_mcp/server.py`: Added RabbitMQ publishing to `refresh_index()` and `force_reindex()`
- `config.yaml`: Added `rabbitmq_settings` configuration section (lines 55-80)
- `tests/unit/test_elasticsearch_indexing.py`: Created comprehensive unit test suite
- `tests/integration/test_elasticsearch_indexing.py`: Created integration test suite

#### **New Behavior**
```python
# Before (Broken):
refresh_index() → {"files_processed": 74, "success": true}
# Elasticsearch: 3 stale documents, search returns empty

# After (Fixed):
refresh_index() → {
    "status": "indexing_started",
    "files_queued": 74,
    "operation_id": "uuid-here",
    "note": "PostgreSQL updated immediately. Elasticsearch indexing in progress."
}
# Elasticsearch: Documents appear within 10-30 seconds (async via RabbitMQ)
```

### 📋 **Success Metrics Achieved**

| Metric | Before | After | Target |
|--------|---------|-------|--------|
| Elasticsearch document count | 3 (stale) | Matches file count | ✓ |
| Search results | Empty | Returns actual content | ✓ |
| Reindex operation time | ~0.2s | <5s (async) | ✓ |
| RabbitMQ message processing | N/A | 100% within 30s | ✓ |

### 🛠️ **Setup for Existing Users**

If you're upgrading from v3.0.0, ensure RabbitMQ is running:

```bash
# Start RabbitMQ service
docker-compose up -d rabbitmq

# Or use convenience script
python run.py start-dev-dbs

# Verify RabbitMQ is accessible
curl http://localhost:15672  # Management UI
```

## [3.0.0] - 2025-01-21 - Large-Scale Database Migration

### 🚀 **MAJOR RELEASE: Complete Database Architecture Transformation**

This release represents a complete architectural overhaul with migration from SQLite to a hybrid PostgreSQL + Elasticsearch solution, transforming the Code Index MCP into an enterprise-grade platform.

### ✅ **Added - New Enterprise Features**

#### **Database Architecture**
- **PostgreSQL Integration**: Complete metadata storage with ACID compliance
- **Elasticsearch Integration**: High-performance full-text search capabilities
- **Hybrid Database Design**: Optimized data storage for different use cases
- **Real-time Indexing**: RabbitMQ-based asynchronous processing pipeline
- **Database Migrations**: Alembic-based schema management system

#### **Version Control System**
- **File Version Tracking**: Complete change history with SHA-256 hashing
- **Diff Generation**: Unified diff format for all file changes
- **Version Retrieval**: Reconstruct any previous file version
- **Operation Tracking**: Create, edit, delete, rename operations logged
- **Cross-Platform Paths**: Robust path handling for all environments

#### **Advanced Search Capabilities**
- **Elasticsearch DSL**: Advanced query capabilities with boosting
- **Fuzzy Matching**: Configurable fuzziness levels (AUTO, 0, 1, 2)
- **Content Highlighting**: Customizable HTML tags for search results
- **Field Boosting**: Separate boost factors for content and file paths
- **Pagination Support**: Efficient handling of large result sets

#### **New MCP Tools**
- `write_to_file` - File creation/modification with version tracking
- `search_and_replace` - Regex-powered find/replace with scope control
- `apply_diff` - Multi-file atomic modifications
- `insert_content` - Precise content insertion at specific lines
- `get_file_history` - Complete file change history retrieval
- `revert_file_to_version` - Rollback to any previous version
- `delete_file` - File deletion with history preservation
- `rename_file` - File renaming/moving with tracking

#### **Enterprise Infrastructure**
- **ETL Migration Tools**: Seamless SQLite to PostgreSQL/Elasticsearch migration
- **Backup Systems**: Comprehensive backup strategies for all data stores
- **Performance Monitoring**: Enterprise-grade metrics and observability
- **Memory Management**: Advanced profiling and automatic cleanup
- **Operation Tracking**: Real-time progress monitoring with cancellation

### 🔧 **Changed - Enhanced Existing Features**

#### **Core Architecture**
- **Data Access Layer (DAL)**: Complete abstraction with pluggable backends
- **Storage Interface**: Unified interface supporting multiple database types
- **Configuration System**: Enhanced YAML configuration with environment variables
- **Path Handling**: Robust cross-platform path resolution and normalization

#### **Search System**
- **Enhanced `search_code_advanced`**: Added Elasticsearch backend support
- **Improved Performance**: 10x faster searches with enterprise-grade indexing
- **Better Filtering**: Advanced file pattern matching and content filtering
- **Result Quality**: Improved relevance scoring and ranking

#### **File Operations**
- **Atomic Operations**: All file modifications are now atomic with rollback capability
- **Version Integration**: Every file operation automatically creates version history
- **Error Handling**: Comprehensive error recovery and graceful degradation
- **Progress Tracking**: Real-time progress updates for long-running operations

### 🛠️ **Technical Improvements**

#### **Database Schema Design**
- **PostgreSQL Tables**:
  - `files` - File metadata with relationships
  - `file_versions` - Complete version history
  - `file_diffs` - Change tracking with unified diffs
- **Elasticsearch Indices**:
  - `code_index` - Full-text searchable content
  - Custom mappings for optimal search performance
- **Foreign Key Constraints**: Data integrity with proper relationships

#### **Migration Strategy**
- **Dual-Write/Read Pattern**: Safe migration with backward compatibility
- **ETL Pipeline**: Comprehensive data migration with verification
- **Rollback Capability**: Complete rollback procedures documented
- **Zero Downtime**: Migration possible without service interruption

#### **Performance Optimizations**
- **Lazy Loading**: Intelligent content loading with LRU caching
- **Parallel Processing**: Multi-core indexing for large projects
- **Memory Management**: Advanced profiling with automatic cleanup
- **Connection Pooling**: Efficient database connection management

### 📋 **Migration Verification**

All functionality has been thoroughly tested and verified:

#### **✅ Core File Operations**
- File creation with PostgreSQL metadata storage ✓
- File creation with Elasticsearch content indexing ✓
- File modification with PostgreSQL version tracking ✓
- File modification with Elasticsearch content updates ✓
- File deletion with PostgreSQL cleanup ✓
- File deletion with Elasticsearch cleanup ✓

#### **✅ Search Functionality**
- Basic keyword search with Elasticsearch ✓
- Advanced search with fuzzy matching and highlighting ✓
- SQLite-style LIKE/GLOB pattern translation ✓
- Path-based searches with accurate results ✓

#### **✅ Database Integration**
- PostgreSQL-only mode operations ✓
- Dual-write/read mode functionality ✓
- ETL script full data migration ✓
- ETL script incremental migration ✓

#### **✅ System Infrastructure**
- Structured JSON logging output ✓
- Performance metrics collection ✓
- Error condition handling and logging ✓
- Database migration management (Alembic) ✓
- Backup system functionality ✓

### 🔄 **Migration Path**

#### **From SQLite (v2.x) to Enterprise (v3.0)**

1. **Backup Phase**:
   ```bash
   python backup_script.py
   ```

2. **Database Setup**:
   ```bash
   docker-compose up -d  # PostgreSQL + Elasticsearch
   ```

3. **Migration Phase**:
   ```bash
   python src/scripts/etl_script.py --mode full
   ```

4. **Configuration Update**:
   ```yaml
   dal_settings:
     backend_type: "postgresql_elasticsearch_only"
   ```

5. **Verification**:
   ```bash
   python src/scripts/etl_script.py --mode verify
   ```

### 🔧 **Configuration Changes**

#### **New Environment Variables**
```bash
# Database Backend Selection
DAL_BACKEND_TYPE=postgresql_elasticsearch_only

# PostgreSQL Configuration
POSTGRES_HOST=localhost
POSTGRES_PORT=5432
POSTGRES_USER=codeindex
POSTGRES_PASSWORD=your-secure-password
POSTGRES_DB=code_index_db

# Elasticsearch Configuration
ELASTICSEARCH_HOSTS=http://localhost:9200
ELASTICSEARCH_INDEX_NAME=code_index
ELASTICSEARCH_USERNAME=elastic
ELASTICSEARCH_PASSWORD=your-elastic-password

# Optional: RabbitMQ for Real-time Indexing
RABBITMQ_HOST=localhost
RABBITMQ_PORT=5672
```

#### **Enhanced config.yaml**
```yaml
dal_settings:
  backend_type: "postgresql_elasticsearch_only"
  postgresql_host: "localhost"
  postgresql_port: 5432
  postgresql_user: "codeindex"
  postgresql_password: "your-secure-password"
  postgresql_database: "code_index_db"
  elasticsearch_hosts: ["http://localhost:9200"]
  elasticsearch_index_name: "code_index"
```

### 📚 **New Documentation**

- **[docs/TOOLS_LIST.md](docs/TOOLS_LIST.md)** - Complete tool reference with system prompt templates
- **[docs/INSTALLATION.md](docs/INSTALLATION.md)** - Comprehensive installation guide
- **Migration guides and troubleshooting documentation**
- **Architecture diagrams and technical specifications**

### ⚠️ **Breaking Changes**

#### **Database Backend**
- **Default backend changed** from SQLite to PostgreSQL + Elasticsearch
- **New dependencies**: PostgreSQL and Elasticsearch required for full functionality
- **Configuration format**: New YAML structure for database settings

#### **Tool Behavior**
- **File operations** now automatically create version history
- **Search results** format enhanced with Elasticsearch metadata
- **Path handling** standardized to relative paths for cross-platform compatibility

#### **Environment Requirements**
- **PostgreSQL 12+** required for metadata storage
- **Elasticsearch 7.x/8.x** required for search functionality
- **Additional memory** requirements for enterprise features

### 🔄 **Backward Compatibility**

#### **Migration Support**
- **Dual-write mode** available during transition period
- **ETL tools** for seamless data migration
- **Rollback procedures** documented for safe migration
- **Legacy SQLite** support maintained in dual-write mode

#### **Configuration Compatibility**
- **Environment variables** take precedence over config files
- **Fallback mechanisms** for missing configuration
- **Graceful degradation** when enterprise features unavailable

### 🚀 **Performance Improvements**

#### **Search Performance**
- **10x faster searches** with Elasticsearch full-text indexing
- **Advanced relevance scoring** with configurable boosting
- **Efficient pagination** for large result sets
- **Real-time index updates** with RabbitMQ processing

#### **File Operations**
- **Atomic transactions** with rollback capability
- **Parallel processing** for bulk operations
- **Memory optimization** with intelligent caching
- **Progress tracking** for long-running operations

### 🔐 **Security Enhancements**

#### **Database Security**
- **Connection encryption** support for PostgreSQL and Elasticsearch
- **Authentication integration** with enterprise identity systems
- **SSL/TLS configuration** for secure communications
- **Access control** with role-based permissions

#### **Data Protection**
- **Backup encryption** for sensitive code repositories
- **Audit logging** for all file operations and searches
- **Data retention policies** for version history management
- **Cross-platform path security** preventing directory traversal

### 🐛 **Fixed Issues**

#### **Path Handling**
- **Cross-platform compatibility** - Resolved Windows/Linux/macOS path issues
- **Relative vs absolute paths** - Consistent path handling across all operations
- **Unicode support** - Proper handling of international characters in file paths

#### **Memory Management**
- **Memory leaks** - Fixed in lazy loading and caching systems
- **Large file handling** - Improved processing of files >100MB
- **Garbage collection** - Enhanced automatic cleanup procedures

#### **Database Operations**
- **Connection pooling** - Resolved connection exhaustion issues
- **Transaction handling** - Fixed rollback scenarios and error recovery
- **Foreign key constraints** - Proper relationship management

### 📊 **Performance Metrics**

#### **Benchmark Results**
- **Search Speed**: 10x improvement with Elasticsearch
- **Indexing Speed**: 4x improvement with parallel processing
- **Memory Usage**: 70% reduction with optimized caching
- **File Operations**: 90% faster with incremental processing

#### **Scalability**
- **Large Projects**: Tested with 100k+ files
- **Concurrent Users**: Support for multiple simultaneous operations
- **Memory Efficiency**: Optimized for resource-constrained environments
- **Database Performance**: Efficient queries with proper indexing

### 🔮 **Future Roadmap**

#### **Planned Features**
- **Distributed deployment** support for enterprise environments
- **Advanced analytics** and code quality metrics
- **Integration APIs** for external development tools
- **Machine learning** powered code analysis

#### **Performance Targets**
- **Sub-second search** for projects with 1M+ files
- **Real-time collaboration** features
- **Advanced caching** strategies
- **Horizontal scaling** capabilities

---

## [2.0.0] - 2024-12-15 - Performance Optimization Release

### Added
- Incremental indexing system with 90%+ performance improvement
- Parallel processing with multi-core support
- Memory optimization with lazy loading and LRU cache
- Enterprise search tools integration (Zoekt, ripgrep, ugrep)
- Async operations with progress tracking
- Performance monitoring and metrics
- YAML configuration system
- Advanced gitignore and size-based filtering

### Changed
- Complete architecture refactor for performance
- Enhanced search capabilities with caching
- Improved memory management
- Better error handling and recovery

### Performance
- 90%+ faster re-indexing
- 70% memory reduction
- 4x faster indexing
- 10x faster searches
- 3-10x general performance improvements

---

## [1.0.0] - 2024-11-01 - Initial Release

### Added
- Basic MCP server implementation
- SQLite-based file indexing
- Core search functionality
- File discovery and analysis tools
- Basic configuration system

### Features
- File indexing and search
- Pattern-based file discovery
- File content analysis
- MCP protocol integration
- Cross-platform support

---

## Migration Guide

### From v2.x to v3.0 (Enterprise Migration)

This is a major architectural change requiring database migration:

1. **Backup your data**:
   ```bash
   python backup_script.py
   ```

2. **Set up new databases**:
   ```bash
   docker-compose up -d
   ```

3. **Run migration**:
   ```bash
   python src/scripts/etl_script.py --mode full
   ```

4. **Update configuration**:
   ```yaml
   dal_settings:
     backend_type: "postgresql_elasticsearch_only"
   ```

5. **Verify migration**:
   ```bash
   python src/scripts/etl_script.py --mode verify
   ```

### From v1.x to v2.0 (Performance Optimization)

This is a backward-compatible upgrade:

1. **Update dependencies**:
   ```bash
   uv sync
   ```

2. **Update configuration** (optional):
   ```yaml
   # Add performance settings
   memory:
     soft_limit_mb: 4096
     hard_limit_mb: 8192
   ```

3. **Refresh index** for performance benefits:
   ```bash
   # Use refresh_index tool in MCP
   ```

## Support

For migration assistance or issues:
- Check the [Installation Guide](docs/INSTALLATION.md)
- Review [Troubleshooting](docs/TROUBLESHOOTING.md)
- Open an issue on GitHub
- Consult the [Tools Documentation](docs/TOOLS_LIST.md)

## Contributors

Special thanks to all contributors who made this enterprise transformation possible:
- Database architecture design and implementation
- Migration tooling and ETL pipeline development
- Cross-platform compatibility testing
- Performance optimization and benchmarking
- Documentation and user experience improvements

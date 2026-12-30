<!-- SPDX-License-Identifier: LicenseRef-MITNC-1.0 -->
# LeIndex Desktop

A local desktop companion to the LeIndex CLI. Open a project, browse code, build a local index, search it, trace callers and callees, inspect impact, and review changes before saving them. Desktop does not replace the CLI or install anything into your coding agent.

## Run it

**Linux x86-64 preview:** Extract the unpacked build archive as a directory, and run its **leindex-desktop** executable from a graphical session with Electron's Linux sandbox supported. Keep the rest of the directory beside the executable. This is an unsigned developer preview, not a published release. The installed LeIndex engine is a separate dependency.

1. Install [LeIndex 2.2.1](https://github.com/scooter-lacroix/LeIndex/releases/tag/v2.2.1) for your system.
2. In Desktop, use **Settings → Choose executable** if the engine is not already detected. Select the installed **leindex** (or **leindex.exe** on Windows) from a source you trust.
3. Choose **Open project**. Source browsing works before indexing. Choose **Build index** for ranked search, map, and graph features.
4. Open a search hit or file. Choose **Edit file → Review diff → Save reviewed changes**, and confirm in the native dialog. Refresh the index to include the edit. **Undo last save** restores the previous bytes only if the file has not changed outside Desktop.
5. In **Agent setup**, copy the local MCP configuration into a client that accepts **mcpServers** JSON. This is not a permission grant: configure the client to allow only the tools you actually want it to use.

Opening a project is explicit. Desktop remembers up to eight selected folders on this device; the **×** beside a recent project forgets it without deleting anything.

### Develop and verify

Use Node.js 22+ and npm on a system supported by Electron. From a checkout of this branch:

    cd desktop
    npm ci
    npm start

Point **LEINDEX_TEST_BINARY** at an absolute path to an official **leindex** binary. **npm test** without it skips the real-engine tests. On Windows, set the same environment variable in PowerShell.

    LEINDEX_TEST_BINARY=/absolute/path/to/leindex npm test

To exercise the actual controls in an Electron window, run this additional test on a graphical desktop with the OS sandbox available. The test supplies fixture inputs at the native file chooser and confirmation boundaries; the renderer, preload, main process, and engine are real.

    LEINDEX_TEST_BINARY=/absolute/path/to/leindex npm run test:desktop

For an unpacked native build, run **npm run build:dir**. **npm run build** targets AppImage on Linux, DMG on macOS, and NSIS on Windows. Build and sign on the corresponding platform before distributing releases. The Linux x86-64 unpacked package was assembled in the cloud. Native visual/interaction testing and macOS/Windows installers are not qualified here. See [verification](VERIFICATION.md).

## Why not just open the old dashboard?

The mounted Bun dashboard calls JSON endpoints at 127.0.0.1:47269. The documented **leindex serve** starts the MCP HTTP server, defaults to port 47500, and advertises /mcp and /health, not the dashboard's /api/health, /api/codebases, or WebSocket paths. **leindex dashboard** starts Bun, not the dashboard API. The richer old router and editor components are not mounted by the actual dashboard entry point. Desktop uses those workflows, not the mismatched HTTP transport. No prior dashboard routes, CLI commands, packaging, or MCP behavior were changed for this companion.

Desktop uses a Chromium/Electron window and constrained IPC. Tauri 2 was considered, but would require another Rust/WebKit build chain and platform-specific WebView verification. Electron avoids reliance on a separate browser or WebView while retaining sandboxed renderer isolation. It still needs an OS desktop session to run. Desktop owns one stdio MCP child per active project and uses the real LeIndex CLI for cancellable index runs. It never hosts an HTTP port. Engine calls request MCP tier l2 and decode structured or l2 JSON results, not formatted terminal rows.

## Feature and API matrix

| Desktop control | Real engine/API | Scope and qualification |
| --- | --- | --- |
| Project browser and recent folders | Native folder chooser; desktop settings | Explicit project, no home discovery. Recents are local history, not global registry sync. |
| Build / refresh / force rebuild / cancel | **leindex index** with progress and optional force | Real engine process and in-project index. Force rebuild is separately confirmed. Cancellation stops the Desktop child. It doesn't delete earlier generations. |
| Index status | **leindex_manage**, action **state** | Counts, usability and freshness. An absent in-project index is shown as not indexed without launching the engine. |
| Ranked search | **leindex_explore**, mode **search** | Local TF-IDF and structure with optional scope. Code, prose, exact-symbol, conceptual and auto scoring. No hybrid/remote provider is claimed. |
| Exact source and AST patterns | **leindex_explore**, modes **find**, **structural** | Root-scoped with optional file/dir filter. Never forwards arbitrary external paths. AST requires a supporting engine build. |
| Source files and symbols | Bounded local file operations; **leindex_explore file_summary** | Existing UTF-8 files and source jumps from search. Engine hits are filtered to the selected workspace. |
| Project map | **leindex_explore project_map** | Indexed file inventory, dependency counts, top symbols, and paging. Not a whole-project graph. |
| Relationship graph | **leindex_explore symbol_lookup** | Symbol-centered directed graph and actual caller/callee lists. Large relationship sets are bounded. |
| Change impact | **leindex_analyze impact** | Read-only influence for modify/delete/rename. Refuses a different resolved definition. Doesn't make the change. |
| Review, save, undo | Desktop-contained local file I/O | Single existing text file, complete diff, native confirmation, stale revision rejection, atomic replacement. Last save only. No agent batch apply/rename or new-file creation. |
| Settings and diagnostics | Engine **--version**; **leindex_analyze diagnostics** | Chooses a trusted executable and shows real engine details. No model installation or service config. |
| Coding agent setup | **leindex mcp --project** | Copyable local config, no agent installation, sign-in, automatic config mutation or remote proxy. |
| CLI-only | **analyze / context / phase / tools / serve / dashboard / cleanup / retention / storage / setup / daemon / services / config / tui** | Not wrappers around these commands. Search, status, impact and diagnostics use MCP counterparts above. Other commands remain available in the CLI. |
| MCP-only: Explore | Advanced regex/options, external path find, read_symbol, context | Intentionally excluded or not wired in the preview. Source reading is local Desktop I/O. |
| MCP-only: Analyze | deep and phase | Not wired in the preview. |
| MCP-only: Manage | global projects, evict, lease, cleanup, run, how_to_test | Not exposed. Arbitrary command execution is intentionally excluded. |
| MCP-only: Edit | preview/apply batches, semantic rename/write, syntax/build validation | Not exposed through the agent router in Desktop. Single-file Desktop edits do not run scripts. |
| MCP-only: Git | status, diff, log, show, blame, branch, remote, add, commit, checkout, stash, tag, merge, rebase, push, reset, force | No Git control surface in this preview. Desktop doesn't modify Git history. |

## Files and limits

- Desktop uses its own engine profile, with neural/remote search, background watching, automatic indexing, precision helpers, and telemetry integrations disabled. It doesn't inherit provider tokens, custom loaders, or Git credentials from the launcher environment. These are app safeguards, not a network jail for a third-party executable.
- Use trusted installations and trusted local projects. Desktop shares only the normal **in-project .leindex** store. It neither operates on nor migrates a CLI fallback index from a separate location. If you already use a fallback or neural/fragment index, keep managing it with your configured CLI. On explicit Build, Desktop creates the in-project metadata directory, if missing, before allowing LeIndex to choose any fallback. It refuses offline refresh for neural/fragment or unrecognized generation formats. Do not refresh with Desktop while another process is actively writing the same index.
- Desktop checks stored metadata links/special entries recursively before starting a new engine session or index writer (up to 12 metadata levels and 125,000 entries). Browse/edit rejects links, builds/caches, hidden paths, common credential filenames, malformed UTF-8, and files above 512 KiB. It preserves uniform LF/CRLF and UTF-8 BOMs; mixed line endings are read-only. Linux writes anchor the parent descriptor and repeat path/revision checks; other platforms recheck identity, rather than sandboxing against hostile local processes that can race operations. The LeIndex scanner still follows its own source ignore configuration. The Desktop file filter is not a secret finder.
- If the CLI or another agent updates the index, reopen the folder to restart Desktop's MCP session. Desktop doesn't change your CLI installation or its configuration. Undo is available only for the last Desktop save in the session and refuses external changes.
- New companion files use the scoped [MITNC-1.0 notice](LICENSE). Existing LeIndex files, dependencies, bundled runtime and third-party files retain their original terms.

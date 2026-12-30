<!-- SPDX-License-Identifier: LicenseRef-MITNC-1.0 -->
# LeIndex Desktop 0.1.0 — developer preview verification

Source-only addition to LeIndex base revision `d49fa5e094f138a6e332ae6f1b704b5a5f87617b`. The CLI, MCP and dashboard were not replaced or modified. Desktop is an independent Electron companion to a separately installed LeIndex engine.

## Verified on Linux x86-64

- Official LeIndex 2.2.0 binary SHA-256 `2d9a1f08314f8c538e1f2142bf79f1050675267e3600ebd4985d86dbf6bf253e`: 12/12 tests passed, no failures or skips.
- Official LeIndex 2.2.1 binary SHA-256 `b10115f4ba95b82f2535b4b953cc9425445d5b5306720788355f6a06f6c1dfe6`: 12/12 tests passed, no failures or skips.
- Tests exercised real CLI/MCP indexing, scoped ranked/exact/AST retrieval, caller and impact relationships; reviewed save → reindex → renamed symbol found, old absent → undo/reindex; disconnect/recovery and cancellation; fallback-store isolation; authorizing exactly the reviewed draft; nested metadata symlinks, path traversal, stale and linked/special source files, malformed UTF-8, CRLF/BOM and concurrency.
- The shared-index neural preservation guard was challenged using a synthetic altered Neural CAS layer reference. This proves rejection of the adversarial metadata condition, not that a neural model was installed or executed.
- Electron 42.2.0 Linux x64 unpacked package assembled from official runtime (executable SHA-256 `4cef137da0cf3c33cf3589e1755f8b6c2e3ed3a67643c4e44197dd1bee505656`). Application ASAR SHA-256 `292cf6fdaebfcef6a5b824d45f5e1bfb156f059a56eff0bb8e00b2352c57fab7`; all packaged application source matched the tested snapshot byte-for-byte, and the included diff 8.0.4 runtime dependency was inspected and exercised. Packaging produced a dependency-collector warning about extraneous dev modules in an isolated linked dependency directory; the required runtime code, package entry point and Electron runtime were verified independently. Package tree: 75 files, 316,824,445 bytes; sorted SHA-256 manifest digest `e28468a144dc3449c26e3ad8e11dd6429c092d3878c7c4622f6e2dcf62bbb875`.
- Source/test manifest digest `a6af8d94e1c5e742b518965d08bb3a09926dbf27f2b4d6e21ed5acc3047a3f12`.

## Not verified / not included

The cloud does not permit the local sockets needed by Electron's process singleton; native launch failed before rendering. Graphical interaction and visual quality have not been qualified. The native-driver test is provided for a normal graphical desktop. No app sandbox was disabled. macOS/Windows builds, signing and actual installer execution were not tested. The unpacked archive is a developer preview, not a production release. No neural embeddings, full CLI/MCP parity, batch edits, Git write surface, or cross-process concurrent writer guarantee is claimed. See the feature matrix in README.md, use trusted local projects, and avoid concurrent index writers.

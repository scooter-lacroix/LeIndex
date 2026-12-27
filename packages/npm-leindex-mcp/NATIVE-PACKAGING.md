# Hookless npm runtime packaging (forward candidate)

This is a new npm packaging generation, not a rewrite of the historical
`@leindex/mcp@2.2.1` tarball. The unpublished candidate is npm
`2.2.2-rc.0`, with a separate native version pin to the existing LeIndex
`v2.2.1` release. The five packages share an exact npm version. No package
contains an install lifecycle, downloader or activation step.

| Native package suffix | npm platform | Architecture | libc |
| --- | --- | --- | --- |
| `linux-x64-gnu` | Linux | x86-64 | glibc 2.39+ |
| `linux-arm64-gnu` | Linux | ARM64 | glibc 2.39+ |
| `darwin-arm64` | macOS | ARM64 | — |
| `win32-x64` | Windows | x86-64 | — |

The wrapper resolves only the closest ordinary installation of its exact
companion package relative to itself, checks the platform and ABI, and
checks the bytes of the executable, daemon where shipped, and ORT files
against its own lock before running anything. It never searches PATH or
NODE_PATH for a different LeIndex. Missing or omitted optional packages
fail clearly rather than triggering another installer. An explicit existing
developer override (`LEINDEX_BINARY_PATH`) is not part of this assurance.

## Prepare and qualify without publishing

This forward RC source is private. Its package names, exact optional
dependency versions and native v2.2.1 identities are unchanged. The wrapper
and all generated companions are mechanically marked `private: true`.
The historical production release workflow is not changed.

From the repository root, with a new private scratch directory:

```sh
cd packages/npm-leindex-mcp
python3 prepare-private-inputs.py --out /tmp/leindex-inputs
python3 test-rust-corpus.py
LEINDEX_PRIVATE_INPUTS=/tmp/leindex-inputs python3 test-private-notices.py
python3 stage-native-packs.py \
  --archives /tmp/leindex-inputs/archives \
  --wheels /tmp/leindex-inputs/wheels \
  --root-license /tmp/leindex-inputs/native-root/LICENSE \
  --out /tmp/leindex-stage
python3 pack-private.py --stage /tmp/leindex-stage \
  --npm-cli /tmp/leindex-inputs/npm/package/bin/npm-cli.js \
  --source-revision "$GITHUB_SHA" --out /tmp/leindex-packs
python3 qualify-native-packs.py --packs /tmp/leindex-packs \
  --npm-cli /tmp/leindex-inputs/npm/package/bin/npm-cli.js \
  --expected-revision "$GITHUB_SHA" --target linux-x64 \
  --out /tmp/leindex-receipt
```

The ordinary repo PR fixture workflow supplies the exact candidate SHA and
runs the installed checks on standard Linux x64, Linux ARM64, Apple Silicon,
and Windows x64 hosts. It checks the actual host and selected package,
byte-exact installed payload/notices, real MCP and Setup check, and CPU
ORT loading; it requires an active verified Unix daemon, including direct
wire-v2 and same-process wrapper activity. Windows is deliberately inline
only because the historical native archive has no daemon. No paid runner,
public registry write, secret, install script opt-in, or publish step.

The read-only preparation job verifies all five private packs and uploads
only a text manifest, never the unreviewed companion tarballs to this
public repository. Each matrix job independently prepares private packages
from the same pinned public source artifacts and compares exact member
identities; host tar digests are reported separately. Receipts identify the
actual tested source and native release pins. A local explicit
`--source-patch-sha` / `--expected-patch-sha` works for an uncommitted
source patch. A local `--local-inline-diagnostic` **exits 2** after the
installed inline checks and is forbidden in GitHub Actions; it is never
native daemon or production qualification.

`--generate-lock` only proposes an alternate native payload lock in fresh
private staging; it is not a normal notice-verified pack path. The ordinary
private pack gate requires verified native root/ONNX Runtime notice bytes.

## Use after the qualified packages are published

No new public npm version is created by this development lane. When the
approved packages have actually been published, use ordinary
`npm install @leindex/mcp` or `npm install --global @leindex/mcp`. Keep
usual optional dependencies enabled. Identify the installed wrapper from
its exact package directory with `node -- <absolute package>/index.js`;
use its explicit `bin/mcp-wrapper.js` or the verified generated npm bin
entry. In a nested layout, an unrelated old top-level bin may coexist.

## Distribution review is not complete

The exact four PyPI wheel bodies and ONNX Runtime supplied notice files,
including the MIGraphX wheel's declared License-File, and the native
tagged root LICENSE are verified and included as separate exact files.
This does not prove the entire statically linked binary notice closure.

All 429 observed registry source identities in the release's fresh build
logs have exact checksums and a conservative unreviewed inventory in
`rust-notice-review.json`. `rust-notice-gaps.json` records remaining
specific source-text gaps: anndists and tree-sitter-scss on all normal
target graphs, and two objc2 crates' incomplete guidance on macOS ARM64.
The review corpus is separate private evidence; unreviewed Rust/dependency
license candidates are not redistributed in these source-test packs.

`python3 notice-gate.py --require-publication-ready` fails closed. Both
the source and staged packages are private; no workflow can publish
from this candidate. A separately authorized, independently reviewed
source/license disposition (including all applicable dependency/source
obligations), a version-specific publisher plan and actual native platform
evidence are required before changing that status. No source test, inline
fallback, or self-report constitutes public distribution approval.

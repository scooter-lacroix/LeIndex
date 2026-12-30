# LeIndex 2.5: the Rust/Blood boundary

LeIndex still has one product, one CLI, and one index format. The dedicated
Blood routine extracts case-folded byte trigrams for eligible dense text
inputs. It performs no I/O, never owns the caller's memory, and returns the
same trigrams as the Rust routine. Rust still sorts the trigrams, publishes the
index, handles file freshness and decoding, and runs regex verification,
parsing, graph, and retrieval. Small inputs, files above the tested size
boundary, and native refusals use Rust.

## Reproduce on Linux x86-64

The prebuilt GNU/Linux x86-64 release contains the static kernel as an explicit
preview. Rust remains the default in every build. Isolated kernel wins did not
translate into a consistent clean or edited text-index gain on the paired mixed
workload, so there is no silent change of backend. Ordinary source builds use
Rust without an additional compiler or dependency:

```sh
cargo install --locked --path .
```

To opt into Blood when building from a checkout, use the official pinned
Blood 0.0.25 distribution and Clang (CI uses Clang 18):

```sh
BLOOD_CC="$(command -v clang-18)" \
LEINDEX_BLOOD="$(bash scripts/prepare-blood-toolchain.sh "$(mktemp -d)/blood")" \
  cargo install --locked --path .
```

The opt-in rejects non-native targets and any compiler executable whose digest
does not match the pinned release. No compiler or external shared library is
needed at runtime. The source package and Linux x86-64 bundle include the
[Blood MIT license and third-party notices](../native/blood/licenses/), taken
byte-for-byte from upstream `427981f4d5a53da52eaa1f70b75170bd23c2de46`.
On a hybrid binary, set `LEINDEX_USE_BLOOD=1` before launching LeIndex to try
Blood on eligible input. `LEINDEX_DISABLE_BLOOD=1` forces Rust even if the
opt-in was inherited. The choice is made once per process. The paired proof
times the same executable with the opt-in absent and explicitly enabled.

## Evidence

The PR-only **Blood hybrid parity and resource proof** workflow compares the
exact base, the hybrid using Rust, and the same hybrid using Blood. Before
recording timings it independently confirms native completion, saturated
continuation in Rust, size bypass, and the explicit Rust-only override, using
static content-free diagnostics from the same release executable. It builds
and queries the actual text index against common synthetic files, verifies
byte-identical index snapshots and results across arms, and tests a same-size,
mtime-preserved edit and a deletion both before and after rebuilding. The
artifact records the source and binary identities, raw measurements,
correctness witnesses, wall-time percentiles, and per-process CPU, peak RSS,
and I/O counters from a tiny native launcher's `wait4` record, not Python's
parent-process memory watermark. It does not benchmark graph/parser rebuilds, provider
execution, production memory or a full workload; repeated builds use warm OS
caches. A relative performance lane qualifies only if its paired median is
at least 1.03× for Blood or 1.15× for the Rust symbol improvement, and the
candidate wins at least five-sixths of paired process cohorts. The artifact
retains nonqualifying results; those are evidence, not silently passed speed
claims. Keep regressions and portability gaps visible rather than extrapolating
microbenchmark speedups to the whole product.

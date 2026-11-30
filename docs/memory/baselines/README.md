# Memory baseline provenance

## `small_repo/contention_3c_2p.json` (2026-11-30)

The original contention observer sent malformed initialization JSON and did
not require successful responses. Its peak (37,016 KiB) measured rejected
requests and cannot be compared with real indexed searches.

This phase alone was regenerated with the corrected observer on the
historical release source `1ef594b66f2d0fc1de68029d9eb1bc718894a321`
(LeIndex 2.0.3). The observer used the unchanged `small_repo` fixture (tree
`e06eeadf3f6b87566552f4cf474a77b9894dec73`), three clients, two projects,
a four-second dwell, 250 ms sampling, and `MALLOC_ARENA_MAX=2`. All three
clients completed 38 validated searches with ranked hits. The combined RSS
peak was 66,048 KiB across 16 samples (Linux 6.18.57, x86_64).

The 10% regression tolerance, absolute ceiling, and all other phase
baselines are unchanged. Do not regenerate all baselines for a change to a
single workload; extract only the corrected phase from the reference
binary's measurement report.

In the matched validation pair, the prior candidate measured 61,620 KiB,
6.7% below the historical release. The selected default release build then
passed all 21 phases in the corrected observer: contention was 58,864 KiB
with 39 verified searches per client, and cold search was 16,596 KiB
against its unchanged 17,789 KiB limit. These are local measurements.
Hosted CI must still verify the candidate; it is not a baseline input.

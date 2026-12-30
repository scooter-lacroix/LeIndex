<!-- SPDX-License-Identifier: LicenseRef-MITNC-1.0 -->
# LeIndex Desktop 0.2.0 advanced preview

The earlier 0.1.0 developer preview remains independent. This source adds actual LeIndex declaration/context/deep tools, an isolated Phase snapshot, and guarded multi-file rename. Neither desktop preview replaces or changes LeIndex CLI/MCP entry points.

Verify with the test commands in README.md. The integration suite requires a trusted official LeIndex release binary selected through LEINDEX_TEST_BINARY. It uses synthetic source only. The additional native runner requires an actual graphical desktop. The cloud was unable to render an Electron window because local process-singleton sockets were denied even with an approved launch; this preview does not claim graphical verification there. No runtime sandbox settings were disabled.

The fixture suite checks native file/caller and deep evidence, full and focused five-phase runs, exact preservation of the user's original fixture source and index bytes, scratch cleanup, a validator-accepted two-file Go rename with explicit save/reindex and undo, and a validator-rejected Python rename with no writes. It also checks that a partial write is rolled back unless an external edit changed the post-write revision. These are fixture-based results, not proof that all language/semantic combinations are safe, or a guarantee of atomicity across processes or a power loss.

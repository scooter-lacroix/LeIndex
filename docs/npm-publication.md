# Publishing the LeIndex npm wrapper

The package is `@leindex/mcp`; it installs the matching native GitHub release archive. A missing npm version is not evidence that the native release needs rebuilding.

## Normal releases

Set repository variable `LEINDEX_NPM_PUBLISH_MODE` deliberately:
- `oidc`: configure an npm trusted publisher for GitHub owner `scooter-lacroix`, repository `LeIndex`, workflow filename `release.yml`, no environment (as currently defined), allowing direct npm publish. The hosted Node 24 job uses OIDC without the npm token. Configure and validate the trusted publisher before selecting this mode.
- `token` (also the existing unset-variable default): legacy publication only when the existing `NPM_TOKEN` secret is available; the historical behavior remains optional. A token's presence is not proof of scope, expiry, or authorization.
- `disabled`: skip optional npm publication.

The existing native/Cargo/PyPI gates remain. GitHub release admission now distinguishes confirmed missing, draft and public release metadata from unknown transport/authentication/parse failures. It checks the fetched local and remote peeled tag before native work; a historical public tag may be inspected without rebuilding, but native work for that version requires the current exact source commit. Unknown release or tag evidence aborts before the build matrix. Public npm checks distinguish a confirmed absence from a transport error, malformed response, package-level failure, or already published version. A newer npm latest is never intentionally moved backwards. A public native release missing only its npm wrapper reports recovery required, without a rebuild, upload, retag, or undraft attempt.

## Recover an existing immutable tag

Use the separate, manually invoked `Recover npm wrapper from existing release` workflow on master. Configure its independent npm trusted publisher for `npm-recovery.yml` and direct npm publish only if you intend to publish; no npm token is passed. Do not dispatch either workflow until the exact release, mode and publication are approved.

Inputs: exact stable version and the full reviewed commit SHA to which the tag must peel. Start with `publish=false` (default). The plan job has contents-read permissions only and cannot mint an OIDC credential. Publication is a separate explicitly selected job; it independently reruns the full verification on a fresh hosted runner and requires the same exact native-asset receipt and npm tarball integrity before using OIDC. For example, v2.2.1's existing public GitHub release is tied to `d49fa5e094f138a6e332ae6f1b704b5a5f87617b`; recheck the live tag and release before any publication. The workflow verifies local and remote tag identity, public release identity, fixed platform archive roster, actual archive SHA-256s against both GitHub asset digests and SHA256SUMS, exact tagged package and Cargo manifest, and the locally packed tarball's exact file roster and bytes. It uses only the fixed tag's Git blobs, not a checkout of unreviewed tag scripts, and npm lifecycles are disabled. It rechecks the release, tag, tarball and npm absence immediately before any publication. Already-published exact versions are skipped, never republished. A registry failure or newer latest is a refusal, not an invitation to publish.

### Historical provenance

The npm trusted-publishing attestation identifies the workflow dispatch commit. A recovery from an earlier tagged commit cannot honestly advertise the later workflow commit as its package source. The default is to refuse historical publication. Only an explicitly approved `publish=true` AND `allow_historical_unattested=true` may publish the exact historical tarball with `--provenance=false`. The workflow writes the reviewed source SHA, dispatch SHA, native-asset receipt, tarball integrity, and this disposition to the run summary; it does not rewrite the tag or add a misleading attestation. For publication at the same immutable workflow/source commit, normal automatic provenance remains enabled. If an exact tag-bound provenance strategy becomes available, prefer it and independently review it before use. This exception applies only to manual historical recovery, never to normal releases.

After any authorized publication the workflow checks the exact public package tarball integrity and latest tag, using bounded read-only retries. If verification fails, investigate the registry state; do not automatically republish or alter tags. A successful dry plan is not a publication, a publisher-account authorization check, or a live MCP install test.

See the official [GitHub release listing semantics](https://docs.github.com/en/rest/releases/releases#list-releases), [npm trusted publishing requirements](https://docs.npmjs.com/trusted-publishers/), [npm publication semantics](https://docs.npmjs.com/cli/v11/commands/npm-publish/), and [GitHub workflow dispatch semantics](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#workflow_dispatch).

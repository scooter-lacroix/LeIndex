#!/usr/bin/env bash
# Shared read-only registry/native verification for both distinct runner jobs.
# This script never publishes nor requests an OIDC token.
set -euo pipefail
STATE=$(python3 scripts/npm_release_state.py "$VERSION")
PLAN=$(python3 scripts/npm_recovery.py plan "$VERSION" "$SOURCE_SHA" "$GITHUB_SHA" "$STATE" "$REQUEST_PUBLISH" "$ALLOW_HISTORICAL")
echo "requested source=$SOURCE_SHA workflow=$GITHUB_SHA registry=$STATE decision=$PLAN" >> "$GITHUB_STEP_SUMMARY"
if [ "$PLAN" = already-present ]; then
  echo "plan=$PLAN" >> "$GITHUB_OUTPUT"
  exit 0
fi
node -e 'const [major,minor]=process.versions.node.split(".").map(Number); if(major<22 || major===22&&minor<14) process.exit(1)'
npm --version | python3 -c 'import sys; v=tuple(map(int,sys.stdin.read().strip().split("."))); assert v >= (11,5,1)'
WORK=$(mktemp -d "$RUNNER_TEMP/leindex-npm-recovery.XXXXXXXX")
mkdir -p "$WORK/source/packages/npm-leindex-mcp/bin" "$WORK/assets"
TAG="v$VERSION"
git fetch --no-tags origin "refs/tags/$TAG:refs/tags/$TAG"
git ls-remote --tags origin "refs/tags/$TAG" "refs/tags/$TAG^{}" > "$WORK/remote-tag"
python3 scripts/npm_recovery.py tag "$VERSION" "$SOURCE_SHA" "$(git rev-parse "refs/tags/$TAG^{commit}")" "$WORK/remote-tag"
# Do not execute scripts from the historical checkout. Extract only the fixed
# package roster as exact Git blobs, rejecting non-file Git modes.
for file in Cargo.toml packages/npm-leindex-mcp/{package.json,index.js,install.js,bin/mcp-wrapper.js,bin/setup-wrapper.js,README.md,LICENSE}; do
  mode=$(git ls-tree "$SOURCE_SHA" -- "$file" | cut -d' ' -f1)
  case "$mode" in 100644|100755) ;; *) exit 1 ;; esac
  git cat-file blob "$SOURCE_SHA:$file" > "$WORK/source/$file"
  case "$mode" in 100755) chmod 755 "$WORK/source/$file" ;; esac
done
python3 scripts/npm_recovery.py source "$VERSION" "$WORK/source"
gh api "repos/scooter-lacroix/LeIndex/releases/tags/$TAG" > "$WORK/release.json"
python3 scripts/npm_recovery.py release "$VERSION" "$SOURCE_SHA" "$WORK/release.json"
gh release download "$TAG" --repo scooter-lacroix/LeIndex --dir "$WORK/assets" \
  --pattern SHA256SUMS \
  --pattern "leindex-$VERSION-linux-x86_64.tar.gz" \
  --pattern "leindex-$VERSION-linux-aarch64.tar.gz" \
  --pattern "leindex-$VERSION-macos-aarch64.tar.gz" \
  --pattern "leindex-$VERSION-windows-x86_64.zip"
python3 scripts/npm_recovery.py assets "$VERSION" "$SOURCE_SHA" "$WORK/release.json" "$WORK/assets" > "$WORK/assets-receipt.json"
(cd "$WORK/source/packages/npm-leindex-mcp"; npm pack --offline --ignore-scripts --json --pack-destination "$WORK")
TARBALL="$WORK/leindex-mcp-$VERSION.tgz"
INTEGRITY=$(python3 scripts/npm_recovery.py pack "$VERSION" "$WORK/source" "$TARBALL")
echo "Native assets receipt:" >> "$GITHUB_STEP_SUMMARY"
cat "$WORK/assets-receipt.json" >> "$GITHUB_STEP_SUMMARY"
echo "Exact npm tarball integrity: $INTEGRITY" >> "$GITHUB_STEP_SUMMARY"

TAG="v$VERSION"
git ls-remote --tags origin "refs/tags/$TAG" "refs/tags/$TAG^{}" > "$WORK/remote-tag-final"
python3 scripts/npm_recovery.py tag "$VERSION" "$SOURCE_SHA" "$(git rev-parse "refs/tags/$TAG^{commit}")" "$WORK/remote-tag-final"
gh api "repos/scooter-lacroix/LeIndex/releases/tags/$TAG" > "$WORK/release-final.json"
python3 scripts/npm_recovery.py assets "$VERSION" "$SOURCE_SHA" "$WORK/release-final.json" "$WORK/assets" > "$WORK/assets-final.json"
cmp "$WORK/assets-receipt.json" "$WORK/assets-final.json"
test "$(python3 scripts/npm_recovery.py pack "$VERSION" "$WORK/source" "$WORK/leindex-mcp-$VERSION.tgz")" = "$INTEGRITY"
STATE=$(python3 scripts/npm_release_state.py "$VERSION")
PLAN=$(python3 scripts/npm_recovery.py plan "$VERSION" "$SOURCE_SHA" "$GITHUB_SHA" "$STATE" "$REQUEST_PUBLISH" "$ALLOW_HISTORICAL")
echo "plan=$PLAN" >> "$GITHUB_OUTPUT"
echo "Final decision: $PLAN" >> "$GITHUB_STEP_SUMMARY"
echo "work=$WORK" >> "$GITHUB_OUTPUT"
echo "integrity=$INTEGRITY" >> "$GITHUB_OUTPUT"
echo "assets_receipt=$(sha256sum "$WORK/assets-receipt.json" | cut -d' ' -f1)" >> "$GITHUB_OUTPUT"

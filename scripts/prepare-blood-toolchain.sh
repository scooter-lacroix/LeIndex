#!/usr/bin/env bash
# Download an immutable compiler input, never execute it here, and fail closed.
set -euo pipefail
if [[ $# != 1 || "$1" != /* || $(uname -s) != Linux || $(uname -m) != x86_64 ]]; then
  echo 'usage (Linux x86_64): prepare-blood-toolchain.sh /absolute/new/directory' >&2
  exit 2
fi
url=https://github.com/anomalyco/blood/releases/download/v0.0.25/blood-0.0.25-linux-x86_64.tar.gz
archive_sha=0c5e90877eda2a174500dbe02f37b35b0c5e771a7e60919b3eb42cb517fd7e84
binary_sha=1b4f8035447afe307ce1c48239579948ddab8b0014e09f44661e7eafd63192de
out=$1
mkdir -m 0700 -- "$out"
trap 'rm -f -- "$out/compiler.tar.gz"' EXIT
curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
  --retry 3 --connect-timeout 15 --max-time 180 -o "$out/compiler.tar.gz" "$url"
( cd "$out"; printf '%s  compiler.tar.gz\n' "$archive_sha" | sha256sum --check --strict ) >&2
tar -xzf "$out/compiler.tar.gz" --no-same-owner --no-same-permissions -C "$out"
( cd "$out"; printf '%s  blood\n' "$binary_sha" | sha256sum --check --strict ) >&2
printf '%s/blood\n' "$out"

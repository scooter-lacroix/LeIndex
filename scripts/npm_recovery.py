#!/usr/bin/env python3
"""Verify the fixed LeIndex npm wrapper and existing native release read-only."""
import base64
import hashlib
import json
import re
import stat
import sys
import tarfile
import time
import tomllib
from pathlib import Path

from npm_release_state import PACKAGE, read_registry, release_state, version_tuple

REPO = "scooter-lacroix/LeIndex"
SHA = re.compile(r"[0-9a-f]{40}\Z")
WRAPPER = Path("packages/npm-leindex-mcp")
FILES = ("package.json", "index.js", "install.js", "bin/mcp-wrapper.js",
         "bin/setup-wrapper.js", "README.md", "LICENSE")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def commit(value):
    require(isinstance(value, str) and SHA.fullmatch(value), "expected full lowercase commit SHA")
    return value


def plan(version, source, workflow, registry, publish, allow_historical):
    version_tuple(version)
    commit(source)
    commit(workflow)
    require(registry in ("present", "absent"), "cannot publish older or unverified version")
    if registry == "present":
        return "already-present"
    if not publish:
        return "plan-only"
    if source == workflow:
        return "publish-attested"
    require(allow_historical, "historical source differs from workflow SHA; explicit unattested recovery required")
    return "publish-historical-unattested"


def check_tag(version, expected, local, remote):
    version_tuple(version)
    commit(expected)
    require(local == expected, "local tag does not peel to the reviewed commit")
    tag = "refs/tags/v" + version
    refs = {}
    for line in remote.splitlines():
        fields = line.split("\t")
        require(len(fields) == 2 and fields[1] in (tag, tag + "^{}"), "unexpected remote tag identity")
        sha, name = fields
        commit(sha)
        require(name not in refs, "duplicate remote tag identity")
        refs[name] = sha
    require(tag in refs and refs.get(tag + "^{}", refs[tag]) == expected,
            "remote tag does not peel to the reviewed commit")


def check_source(version, stage):
    version_tuple(version)
    root = stage / WRAPPER
    require(tomllib.loads((stage / "Cargo.toml").read_text())["package"]["version"] == version,
            "tag Cargo version does not match")
    expected = set(FILES)
    require({str(p.relative_to(root)) for p in root.rglob("*") if not p.is_dir()} == expected,
            "unexpected tagged wrapper file roster")
    for name in FILES:
        p = root / name
        require(stat.S_ISREG(p.lstat().st_mode) and not any(a.is_symlink() for a in (p, *p.parents) if a != stage),
                "unsafe wrapper source")
    for name in ("bin/mcp-wrapper.js", "bin/setup-wrapper.js"):
        require((root / name).stat().st_mode & stat.S_IXUSR, "tagged npm bin is not executable")
    manifest = json.loads((root / "package.json").read_text())
    require(manifest.get("name") == PACKAGE and manifest.get("version") == version
            and manifest.get("private") is False, "tag npm identity mismatch")
    require(manifest.get("repository") == {"type": "git", "url": "https://github.com/" + REPO + ".git",
                                         "directory": str(WRAPPER)}, "tag repository mismatch")
    require(manifest.get("files") == list(FILES[1:]) and manifest.get("main") == "index.js"
            and manifest.get("bin") == {"leindex-mcp": "bin/mcp-wrapper.js"}
            and manifest.get("scripts", {}).get("postinstall") == "node install.js",
            "tag wrapper entrypoint or file roster differs from reviewed packaging")
    require("publishConfig" not in manifest, "unexpected npm publication override")
    return root


def asset_names(version):
    version_tuple(version)
    prefix = "leindex-" + version
    return {prefix + "-linux-x86_64.tar.gz", prefix + "-linux-aarch64.tar.gz",
            prefix + "-macos-aarch64.tar.gz", prefix + "-windows-x86_64.zip"}


def file_digest(path):
    require(stat.S_ISREG(path.lstat().st_mode), "expected regular downloaded file")
    h = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def release_metadata(version, expected, release):
    tag = "v" + version
    commit(expected)
    names = asset_names(version)
    require(release.get("tag_name") == tag and release.get("target_commitish") == expected
            and release.get("draft") is False and release.get("prerelease") is False,
            "not the reviewed public stable native release")
    require(isinstance(release.get("id"), int), "missing release identity")
    assets = {}
    for row in release.get("assets", []):
        name = row.get("name")
        require(name not in assets, "duplicate release asset")
        assets[name] = row
    require(set(assets) == names | {"SHA256SUMS"}, "native release file roster mismatch")
    for name, row in assets.items():
        require(row.get("state") == "uploaded" and isinstance(row.get("id"), int)
                and isinstance(row.get("size"), int) and 0 < row["size"] <= 1024**3
                and isinstance(row.get("digest"), str) and re.fullmatch(r"sha256:[0-9a-f]{64}", row["digest"])
                and row.get("browser_download_url") == "https://github.com/" + REPO + "/releases/download/" + tag + "/" + name,
                "native asset metadata mismatch")
    return assets


def check_assets(version, expected, release, directory):
    tag = "v" + version
    names = asset_names(version)
    assets = release_metadata(version, expected, release)
    require({p.name for p in directory.iterdir()} == set(assets), "downloaded file roster mismatch")
    sums = {}
    checksums = directory / "SHA256SUMS"
    require(stat.S_ISREG(checksums.lstat().st_mode) and 0 < checksums.stat().st_size <= 65536,
            "unsafe or oversized checksum file")
    for line in checksums.read_text().splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  ([A-Za-z0-9_.-]+)", line)
        require(match is not None, "invalid SHA256SUMS line")
        digest, name = match.groups()
        require(name not in sums, "duplicate checksum entry")
        sums[name] = digest
    require(set(sums) == names, "native checksum roster mismatch")
    receipt = {"release_id": release["id"], "tag": tag, "source": expected, "assets": {}}
    for name, row in assets.items():
        path = directory / name
        require(row["size"] == path.stat().st_size, "native asset size mismatch")
        digest = file_digest(path)
        require(row.get("digest") == "sha256:" + digest, "asset disagrees with GitHub SHA-256")
        if name != "SHA256SUMS":
            require(sums[name] == digest, "asset disagrees with published SHA256SUMS")
        receipt["assets"][name] = {"id": row["id"], "size": row["size"], "sha256": digest}
    return receipt


def check_pack(version, stage, archive):
    root = check_source(version, stage)
    require(stat.S_ISREG(archive.lstat().st_mode) and 0 < archive.stat().st_size <= 64 * 1024 * 1024,
            "unsafe or oversized npm archive")
    with tarfile.open(archive, "r:gz") as package:
        members = []
        for member in package:
            require(len(members) < len(FILES), "too many npm tarball members")
            members.append(member)
        require(len(members) == len(FILES) and {m.name for m in members} == {"package/" + f for f in FILES},
                "npm tarball file roster mismatch")
        for member in members:
            source = root / member.name.removeprefix("package/")
            require(member.isfile() and member.size == source.stat().st_size and member.size <= 16 * 1024 * 1024
                    and bool(member.mode & 0o111) == bool(source.stat().st_mode & 0o111),
                    "unsafe or changed npm tarball member")
            require(package.extractfile(member).read() == source.read_bytes(),
                    "npm tarball bytes differ from reviewed tag source")
    return "sha512-" + base64.b64encode(hashlib.sha512(archive.read_bytes()).digest()).decode()


def public_matches(version, integrity, data):
    if release_state(version, data) != "present":
        return False
    return (data["versions"][version].get("dist", {}).get("integrity") == integrity
            and data["dist-tags"]["latest"] == version)


def published(version, integrity):
    for attempt in range(6):
        try:
            if public_matches(version, integrity, read_registry()):
                return
        except (OSError, ValueError, TypeError):
            pass
        if attempt < 5:
            time.sleep(5)
    raise ValueError("public npm package and exact tarball integrity not yet confirmed; do not republish")


def main():
    op, *args = sys.argv[1:]
    if op == "plan":
        version, source, workflow, registry, publish, allow_historical = args
        require(publish in ("true", "false") and allow_historical in ("true", "false"), "invalid recovery consent")
        print(plan(version, source, workflow, registry, publish == "true", allow_historical == "true"))
    elif op == "tag":
        version, expected, local, remote = args
        check_tag(version, expected, local, Path(remote).read_text())
    elif op == "source":
        version, stage = args
        check_source(version, Path(stage))
    elif op == "release":
        version, source, metadata = args
        release_metadata(version, source, json.loads(Path(metadata).read_text()))
    elif op == "assets":
        version, source, metadata, directory = args
        print(json.dumps(check_assets(version, source, json.loads(Path(metadata).read_text()), Path(directory)), sort_keys=True))
    elif op == "pack":
        version, stage, archive = args
        print(check_pack(version, Path(stage), Path(archive)))
    elif op == "published":
        published(*args)
    else:
        raise ValueError("unknown npm recovery check")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, TypeError, tarfile.TarError) as exc:
        print(f"npm recovery refused: {exc}", file=sys.stderr)
        sys.exit(1)

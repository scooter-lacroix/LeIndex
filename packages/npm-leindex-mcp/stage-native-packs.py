#!/usr/bin/env python3
"""Stage hookless npm packages from the four pinned LeIndex v2.2.1 archives.

No network, archive-wide extraction, npm invocation, or registry write.
Pass a new output directory. Review the resulting native lock alongside
the independently downloaded release checksum manifest before packaging.
"""
import argparse
import hashlib
import importlib.util
import tempfile
import json
from pathlib import Path
import shutil
import stat
import tarfile
import zipfile

NATIVE_VERSION = "2.2.1"
MCP_DIR = Path(__file__).resolve().parent
SCHEMA = "leindex-native-npm/v2"
LINUX_BIN = ["bin/leindex", "bin/leindexd"]
LINUX_ORT = ["lib/libonnxruntime.so", "lib/libonnxruntime_providers_shared.so"]
TARGETS = {
    "linux-x64": (
        "linux-x64-gnu", "linux-x86_64", "tar.gz", "2.39",
        "7cde151f70acfd261cca7e53c7d801f61fe1f66e36939a29e1c7063089c30395",
        LINUX_BIN + LINUX_ORT + ["lib/libonnxruntime_providers_migraphx.so"],
    ),
    "linux-arm64": (
        "linux-arm64-gnu", "linux-aarch64", "tar.gz", "2.39",
        "6c10e56f4505891ebee09254bab5d294137d465b7f995e6cf5abd84f203ee164",
        LINUX_BIN + LINUX_ORT,
    ),
    "darwin-arm64": (
        "darwin-arm64", "macos-aarch64", "tar.gz", None,
        "4ee489a3acf039bd2c130e02f7af35bfac801c3650deb1a401e3ef306332032a",
        ["bin/leindex", "bin/leindexd", "lib/libonnxruntime.dylib"],
    ),
    "win32-x64": (
        "win32-x64", "windows-x86_64", "zip", None,
        "fdf1df3f87459c807d9173b966cafc946c66c35dc2325bff584e13841bf18802",
        ["bin/leindex.exe", "lib/onnxruntime.dll", "lib/onnxruntime_providers_shared.dll"],
    ),
}
# npm tarballs do not preserve symlinked ORT aliases. Pin the exact
# versioned file inside the checksum-pinned archive, store it under the normal
# library name, and give the native launcher that absolute path.
ORT_CANONICAL = {
    "lib/libonnxruntime.so": "lib/libonnxruntime.so.1.25.0",
    "lib/libonnxruntime.dylib": "lib/libonnxruntime.1.25.0.dylib",
}


def fingerprint(path):
    with path.open("rb") as file:
        sha = hashlib.sha256()
        for chunk in iter(lambda: file.read(256 * 1024), b""):
            sha.update(chunk)
        return sha.hexdigest()


def write_json(path, obj):
    path.write_text(json.dumps(obj, indent=2, sort_keys=True) + "\n", encoding="utf8", newline="\n")


def copy_members(archive, archive_root, kind, output, paths):
    if kind == "zip":
        with zipfile.ZipFile(archive) as zipped:
            for rel in paths:
                name = f"{archive_root}/{rel}"
                matches = [info for info in zipped.infolist() if info.filename == name]
                if (
                    len(matches) != 1
                    or matches[0].is_dir()
                    or stat.S_IFMT(matches[0].external_attr >> 16) not in (0, stat.S_IFREG)
                ):
                    raise ValueError(f"not one ordinary ZIP member: {name}")
                with zipped.open(matches[0]) as src, (output / rel).open("xb") as dst:
                    shutil.copyfileobj(src, dst)
        return
    with tarfile.open(archive, "r:gz") as tar:
        wanted = {f"{archive_root}/{ORT_CANONICAL.get(rel, rel)}": rel for rel in paths}
        # A single archive traversal, with exact member names and no path creation from the archive.
        seen = set()
        for member in tar:
            rel = wanted.get(member.name)
            if rel is None:
                continue
            if rel in seen or not member.isreg():
                raise ValueError(f"not one ordinary TAR member: {member.name}")
            seen.add(rel)
            with tar.extractfile(member) as src, (output / rel).open("xb") as dst:
                shutil.copyfileobj(src, dst)
        if seen != set(paths):
            raise ValueError(f"missing TAR members: {set(paths) - seen}")


def load_script(filename):
    spec = importlib.util.spec_from_file_location(filename, MCP_DIR / filename)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def stage_inner(archives, out, generate_lock, wheel_stage, notice_status):
    wrapper = json.loads((MCP_DIR / "package.json").read_text(encoding="utf8"))
    package_version = wrapper["version"]
    lock = {"schema": SCHEMA, "packageVersion": package_version,
            "nativeVersion": NATIVE_VERSION, "targets": {}}
    names = {"@leindex/mcp-" + plan[0]: package_version for plan in TARGETS.values()}
    if wrapper["name"] != "@leindex/mcp" or wrapper["optionalDependencies"] != names or wrapper.get("private") is not True:
        raise ValueError("wrapper does not pin precisely this set of platform packages")
    # Check all four immutable release assets before staging any output.
    for _, (_, stem, kind, _, digest, _) in TARGETS.items():
        archive = archives / f"leindex-{NATIVE_VERSION}-{stem}.{kind}"
        if fingerprint(archive) != digest:
            raise ValueError(f"archive SHA256 mismatch: {archive.name}")
    out.mkdir()
    for target, (slug, stem, kind, minimum, digest, paths) in TARGETS.items():
        os_name, arch = target.split("-")
        name = "@leindex/mcp-" + slug
        archive_root = f"leindex-{NATIVE_VERSION}-{stem}"
        native = out / slug
        (native / "bin").mkdir(parents=True)
        (native / "lib").mkdir()
        copy_members(archives / f"{archive_root}.{kind}", archive_root, kind, native, paths)
        payload = {}
        for rel in sorted(paths):
            file = native / rel
            mode = 0o755 if rel.startswith("bin/") else 0o644
            file.chmod(mode)
            if file.stat().st_size == 0:
                raise ValueError(f"empty native payload member: {target} {rel}")
            payload[rel] = {"size": file.stat().st_size, "mode": f"{mode:04o}", "sha256": fingerprint(file)}
        metadata = {"name": name, "version": package_version, "os": [os_name], "cpu": [arch],
                    "private": True, "files": ["bin", "lib", "manifest.json", "licenses", "NOTICE-STAGE.json"], "license": wrapper["license"],
                    "repository": wrapper["repository"], "description": f"LeIndex native runtime ({target})"}
        if minimum:
            metadata["libc"] = ["glibc"]
        write_json(native / "package.json", metadata)
        manifest = {
            "schema": SCHEMA, "package": name, "version": package_version,
            "tag": f"v{NATIVE_VERSION}", "target": target, "archiveSha256": digest, "payload": payload,
            "distributionReview": notice_status,
        }
        if wheel_stage is not None:
            shutil.copytree(wheel_stage / target / "licenses", native / "licenses")
            stage_receipt = json.loads((wheel_stage / "NOTICE-STAGE.json").read_text(encoding="utf8"))
            notices = stage_receipt["targets"][target]
            for rel, entry in sorted(notices.items()):
                file = native / rel
                if file.stat().st_size != entry["bytes"] or fingerprint(file) != entry["sha256"]:
                    raise ValueError("verified notice changed before staging: " + rel)
            write_json(native / "NOTICE-STAGE.json", {
                "scope": stage_receipt["scope"], "target": target, "native_source_commit": stage_receipt["tested_native_source_commit"],
                "notices": notices, "distributionReview": notice_status,
            })
            manifest["noticeStage"] = notices
        write_json(native / "manifest.json", manifest)
        # The wrapper's own LICENSE is retained separately. The exact native root
        # LICENSE is under licenses/leindex, and wheel notices under licenses/onnxruntime.
        shutil.copyfile(MCP_DIR / "LICENSE", native / "LICENSE")
        lock["targets"][target] = {"name": name, "archiveSha256": digest, "payload": payload}
        if minimum:
            lock["targets"][target]["minimumGlibc"] = minimum
    reviewed_lock = MCP_DIR / "native-lock.json"
    if not generate_lock and json.loads(reviewed_lock.read_text(encoding="utf8")) != lock:
        raise ValueError("staged payload differs from reviewed native-lock.json")
    if generate_lock:
        write_json(out / "native-lock.review.json", lock)
    wrapper_dir = out / "wrapper"
    wrapper_dir.mkdir()
    for rel in wrapper["files"]:
        src = MCP_DIR / rel
        if rel == "native-lock.json" and generate_lock:
            src = out / "native-lock.review.json"
        dst = wrapper_dir / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)
    shutil.copy2(MCP_DIR / "package.json", wrapper_dir / "package.json")


def stage(archives, out, generate_lock=False, wheels=None, root_license=None, require_publication_ready=False):
    gate = load_script("notice-gate.py")
    review = MCP_DIR / "rust-notice-review.json"
    notice_status = gate.read_review(review)
    if require_publication_ready:
        gate.require_publication_ready(review)
    if out.exists() or out.is_symlink():
        raise ValueError("output must be a new path")
    if not generate_lock and (wheels is None or root_license is None):
        raise ValueError("normal private pack staging requires exact wheel notices and native root LICENSE")
    if generate_lock and (wheels is None) != (root_license is None):
        raise ValueError("wheel notices and root LICENSE must be provided together")
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="leindex-native-stage-", dir=out.parent) as scratch:
        scratch = Path(scratch)
        wheel_stage = None
        if wheels is not None:
            if generate_lock:
                raise ValueError("source pin review and verified-notice staging are separate operations")
            notice = load_script("stage-ort-notices.py")
            wheel_stage = scratch / "wheel-notices"
            notice.stage(json.loads((MCP_DIR / "ort-notice-lock.json").read_text(encoding="utf8")), wheels,
                         MCP_DIR / "native-lock.json", root_license, wheel_stage)
        candidate = scratch / "result"
        stage_inner(archives, candidate, generate_lock, wheel_stage, notice_status)
        if out.exists() or out.is_symlink():
            raise ValueError("output appeared during staging")
        candidate.rename(out)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archives", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--generate-lock", action="store_true",
                        help="generate a proposed lock in output only; qualification/review required")
    parser.add_argument("--wheels", type=Path, help="directory of exact checksum-pinned ORT wheels")
    parser.add_argument("--root-license", type=Path, help="exact tagged native LeIndex LICENSE, not the npm wrapper license")
    parser.add_argument("--require-publication-ready", action="store_true", help="refuse incomplete distribution notice closure")
    args = parser.parse_args()
    try:
        stage(args.archives.resolve(), args.out.absolute(), args.generate_lock, args.wheels, args.root_license, args.require_publication_ready)
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.exit(1, str(error) + "\n")

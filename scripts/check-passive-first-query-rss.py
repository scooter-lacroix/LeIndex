#!/usr/bin/env python3
"""Matched Linux CLI RSS diagnostic, not a replacement for Memory Budget.

Replay only passive index/search phases through query_suite_cold's first query.
Never launch the remainder of memcheck, providers or an indexer daemon. All
mutable state and cache treatments apply only to a fresh private directory.
"""
import argparse
import csv
import ctypes
import hashlib
import json
import math
import mmap
import os
from pathlib import Path
import platform
import re
import shutil
import stat
from statistics import median
import subprocess
import tempfile
import time


REFERENCE_BUDGET_KIB = 17_789  # Existing query_suite_cold limit; diagnostic only.
PRIOR_HOSTED_HWM_KIB = 18_164
ANSI = re.compile(r"\x1b\[[0-9;]*m")
RANKED = re.compile(r"^\s*(\d+)\. (<FIXTURE>/[^\n]+?) :: (\S+)\s+(\d+)%\s*$", re.M)
STATIC_ENV = {
    "LANG": "C.UTF-8", "PATH": "/usr/bin:/bin", "MALLOC_ARENA_MAX": "2",
    "RUST_MIN_STACK": "16777216", "RUST_BACKTRACE": "1",
    "LEINDEX_FEATURE_DAEMON_CLIENT": "false", "LEINDEX_EMBED_DAEMON": "0",
    "LEINDEX_FEATURE_NEURAL_SEARCH": "false",
    "LEINDEX_FEATURE_REMOTE_EMBEDDINGS": "false",
    "LEINDEX_FEATURE_SYSTEM_ONE": "false", "LEINDEX_FEATURE_PRECISION_INGEST": "false",
}
CONFIG = "[neural]\nenabled = false\n[search]\nrerank_enabled = false\n"


def require(condition, explanation):
    if not condition:
        raise RuntimeError(explanation)


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def json_sha(data):
    return hashlib.sha256(json.dumps(data, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def manifest(directory, exclude_index=False):
    """Actual file bytes, lengths, modes and preserved mtimes (not atime/ctime)."""
    result = {}
    for path in sorted(directory.rglob("*")):
        rel = path.relative_to(directory)
        if exclude_index and ".leindex" in rel.parts:
            continue
        st = path.lstat()
        require(not stat.S_ISLNK(st.st_mode), f"unexpected symlink: {rel}")
        if stat.S_ISDIR(st.st_mode):
            continue
        require(stat.S_ISREG(st.st_mode), f"unexpected non-regular file: {rel}")
        result[str(rel)] = {
            "sha256": sha(path), "bytes": st.st_size, "mode": stat.S_IMODE(st.st_mode),
            "mtime_ns": st.st_mtime_ns,
        }
    return result


def content_only(files):
    return {name: {k: v for k, v in attrs.items() if k != "mtime_ns"} for name, attrs in files.items()}


def replace_private_tree(target, saved):
    require(not target.is_symlink(), f"unexpected restore symlink: {target}")
    if target.exists():
        shutil.rmtree(target)
    if saved.is_dir():
        shutil.copytree(saved, target)


def file_cache(binary, policy):
    """Control only a disposable executable inode and verify actual residency."""
    with binary.open("rb") as f:
        size = os.fstat(f.fileno()).st_size
        # Both policies begin from explicitly synced private files. Residency
        # is witnessed below; we do not claim other kernel caches are equal.
        os.fsync(f.fileno())
        if policy == "resident":
            # Read each byte to establish the same starting residency for both
            # arms (including after a previous cold round); no global cache drop.
            while f.read(1024 * 1024):
                pass
        pages = (size + mmap.PAGESIZE - 1) // mmap.PAGESIZE
        expected = 0 if policy == "cold" else pages
        for attempt in range(4):
            if policy == "cold":
                os.fsync(f.fileno())
                os.posix_fadvise(f.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
            with mmap.mmap(f.fileno(), size, access=mmap.ACCESS_COPY) as mapping:
                ptr = ctypes.c_char.from_buffer(mapping)
                states = (ctypes.c_ubyte * pages)()
                libc = ctypes.CDLL(None, use_errno=True)
                rc = libc.mincore(ctypes.byref(ptr), ctypes.c_size_t(size), states)
                del ptr
                if rc:
                    raise OSError(ctypes.get_errno(), "mincore")
            resident = sum(bool(s & 1) for s in states)
            if resident == expected:
                break
            if attempt < 3:
                if policy == "resident":
                    f.seek(0)
                    while f.read(1024 * 1024):
                        pass
                time.sleep(0.02)
        require(resident == expected,
                f"invalid cache treatment: {policy} {resident}/{pages} pages")
        return resident, pages


def call(binary, args, env, project, out, label, meter=None):
    argv = [str(binary), *map(str, args)]
    if meter:
        argv = [str(meter), str(out / f"{label}.meter.json"), *argv]
    with (out / f"{label}.stdout").open("wb") as stdout, (out / f"{label}.stderr").open("wb") as stderr:
        completed = subprocess.run(argv, cwd=project, env=env, stdout=stdout,
                                   stderr=stderr, timeout=120, check=False)
    require(completed.returncode == 0, f"{label}: exit {completed.returncode}")
    return ANSI.sub("", (out / f"{label}.stdout").read_text()).replace(str(project), "<FIXTURE>")


def prepare(base, project, home, output, env):
    config = home / ".leindex/config"
    config.mkdir(parents=True)
    (config / "leindex.toml").write_text(CONFIG)
    index = lambda label, *flags: call(base, ["index", project, *flags], env, project, output, label)
    index("prepare-01-index")
    call(base, ["search", "function", "--project", project], env, project, output, "prepare-02-query")
    index("prepare-03-force-reindex", "--force")
    index("prepare-04-incremental-noop")
    added = project / "src/incremental_one_file.rs"
    added.write_text("pub fn incremental_one_file_added() -> u32 { 42 }\n")
    index("prepare-05-incremental-one")
    for i in range(10):
        (project / f"src/incremental_burst_{i}.rs").write_text(f"pub fn burst_fn_{i}() -> u32 {{ {i} }}\n")
    index("prepare-06-incremental-burst")
    added.unlink()
    index("prepare-07-incremental-delete")


def verify_ranked(text, project):
    header = re.search(r'Search: "function" \((\d+) results\)', text)
    rows = RANKED.findall(text)
    require(header and int(header[1]) == 10 and len(rows) == 10, "missing full ranked query result")
    require([int(row[0]) for row in rows] == list(range(1, 11)), "rank sequence invalid")
    require(len({(row[1], row[2]) for row in rows}) == 10, "duplicate ranked rows")
    burst = 0
    for _, name, symbol, _ in rows:
        file = project / name.removeprefix("<FIXTURE>/")
        require(file.resolve().is_relative_to(project) and file.is_file(), f"non-fixture result {name}")
        require(re.search(r"\b" + re.escape(symbol) + r"\b", file.read_text()), f"absent symbol {symbol}")
        if re.fullmatch(r"burst_fn_\d+", symbol):
            require(file.name == f"incremental_burst_{symbol.removeprefix('burst_fn_')}.rs",
                    "burst symbol assigned to wrong source file")
            burst += 1
    require(burst > 0, "incrementally added declarations missing from query")
    return hashlib.sha256(text.encode()).hexdigest()


def describe(rows, key):
    values = sorted(row[key] for row in rows)
    return {"min": values[0], "p50": median(values), "p95": values[math.ceil(len(values) * .95)-1],
            "max": values[-1]}


def run(args, temp):
    output = args.output.resolve()
    for path in (args.base_sha, args.head_sha):
        require(re.fullmatch(r"[0-9a-f]{40}", path), "exact Git commit SHA required")
    seed = manifest(args.base_fixture)
    other = manifest(args.head_fixture)
    require(content_only(seed) == content_only(other), "canonical fixture differs across arms")
    baseline_files = (args.base_budget, args.head_budget)
    require(sha(baseline_files[0]) == sha(baseline_files[1]), "existing budget file changed")
    reference = json.loads(baseline_files[0].read_text())
    require(reference["phase"] == "query_suite_cold" and reference["rss_max_kib"] == 16_172,
            "existing baseline changed; this diagnostic is not a budget updater")

    # Private executable copies; never change original or Cargo's executable.
    exe = {}
    for label, original in [("base", args.baseline), ("candidate", args.candidate),
                            ("identical-hot", args.candidate), ("identical-cold", args.candidate)]:
        target = temp / label
        # Explicit byte copy: no hardlinks, reflinks or filesystem copy offload.
        with original.open("rb") as source, target.open("xb") as destination:
            shutil.copyfileobj(source, destination, length=1024 * 1024)
            destination.flush()
            os.fsync(destination.fileno())
        target.chmod(0o700)
        require(sha(target) == sha(original), f"{label}: executable copy mismatch")
        exe[label] = target
    require(len({p.stat().st_ino for p in exe.values()}) == len(exe), "executable inode alias")
    executable_hashes = {label: sha(path) for label, path in exe.items()}
    project, home, snapshot = temp / "small_repo", temp / "home", temp / "snapshot"
    shutil.copytree(args.base_fixture, project)
    env = STATIC_ENV | {"HOME": str(home), "LEINDEX_HOME": str(home / ".leindex")}
    home.mkdir()
    for name in ("base", "candidate"):
        version = call(exe[name], ["--version"], env, project, output, f"{name}-version").strip()
        require(version == f"leindex {args.base_version if name == 'base' else args.head_version}",
                f"wrong {name} package identity: {version}")
    prepare(exe["base"], project, home, output, env)

    original_sources = manifest(project, exclude_index=True)
    expected_added = {f"src/incremental_burst_{i}.rs" for i in range(10)}
    require(set(original_sources) == set(seed) | expected_added, "unexpected prepared source population")
    require(content_only({k: v for k, v in original_sources.items() if k in seed}) == content_only(seed),
            "prepared fixture's original files changed")
    shutil.copytree(project / ".leindex", snapshot / "index")
    shutil.copytree(home, snapshot / "home")
    index_files = manifest(snapshot / "index")
    home_files = manifest(snapshot / "home")
    require("textindex/index-unix.bin" in index_files and "leindex.db" in index_files,
            "missing persisted index")
    state_sha = json_sha({"index": index_files, "home": home_files})
    (output / "fixture-state.json").write_text(json.dumps({
        "canonical_base": seed, "canonical_head": other, "prepared_sources": original_sources,
        "prepared_index": index_files, "prepared_home": home_files, "prepared_state_sha256": state_sha,
    }, indent=2) + "\n")

    raw = []
    normalized = None
    treatment_order = []
    # Alternate both arms and which of the two matched cache treatments comes
    # first each round; control is a *different inode of the same exact bytes*.
    for round_id in range(args.rounds):
        treatments = ["resident", "cold"]
        if round_id % 2:
            treatments.reverse()
        if round_id < args.control_rounds:
            treatments.insert(round_id % 3, "identical-bytes-control")
        treatment_order.append(treatments[:])
        for treatment_position, treatment in enumerate(treatments):
            arms = ["base", "candidate"] if treatment != "identical-bytes-control" else ["identical-hot", "identical-cold"]
            # ABBA: 0,1,1,0, repeated. Even sample counts give balanced
            # first-arm order, with at most one imbalance within either
            # matched treatment-order parity stratum.
            if (round_id % 2) ^ ((round_id // 2) % 2):
                arms.reverse()
            for position, arm in enumerate(arms):
                replace_private_tree(project / ".leindex", snapshot / "index")
                replace_private_tree(home, snapshot / "home")
                before = {"index": manifest(project / ".leindex"), "home": manifest(home)}
                require(json_sha(before) == state_sha, "restored persisted state differs")
                require(manifest(project, exclude_index=True) == original_sources, "prepared source changed")
                policy = treatment if treatment != "identical-bytes-control" else ("resident" if arm.endswith("hot") else "cold")
                resident, pages = file_cache(exe[arm], policy)
                label = f"{round_id:02d}-{treatment}-{arm}"
                text = call(exe[arm], ["search", "function", "--project", project],
                            env, project, output, label, args.meter)
                witness = verify_ranked(text, project)
                if normalized is None:
                    normalized = witness
                require(witness == normalized, f"ranked output changed: {label}")
                metrics = json.loads((output / f"{label}.meter.json").read_text())
                require(metrics["maximum_rss_kib"] > 0 and metrics["wall_ns"] > 0, "invalid process sample")
                after = {"index": manifest(project / ".leindex"), "home": manifest(home)}
                # Query may acquire SQLite WAL/SHM or bookkeeping refs. Retain
                # every difference, but require the actual published text index
                # and source bytes to remain intact.
                require(after["index"]["textindex/index-unix.bin"]["sha256"] ==
                        index_files["textindex/index-unix.bin"]["sha256"], "published text index mutated")
                require(manifest(project, exclude_index=True) == original_sources, "query modified source")
                changes = {area: {name: after[area].get(name)
                                 for name in sorted(before[area].keys() | after[area].keys())
                                 if before[area].get(name) != after[area].get(name)}
                           for area in before}
                row = {"round": round_id, "treatment": treatment, "position": position, "arm": arm,
                       "treatment_position": treatment_position,
                       "cache_policy": policy, "resident_pages_before": resident, "total_pages": pages,
                       "exe_sha256": executable_hashes[arm], "state_before_sha256": state_sha,
                       "state_after_sha256": json_sha(after), "normalized_output_sha256": witness,
                       "state_changes": changes, **metrics}
                raw.append(row)
                with (output / "raw.jsonl").open("a") as stream:
                    stream.write(json.dumps(row) + "\n")

    require(manifest(args.base_fixture) == seed and manifest(args.head_fixture) == other,
            "canonical source mutated")
    require(manifest(snapshot / "index") == index_files and manifest(snapshot / "home") == home_files,
            "immutable snapshot mutated")
    require(all(sha(path) == executable_hashes[name] for name, path in exe.items()), "executable bytes changed")
    require(sha(args.baseline) == executable_hashes["base"] and
            sha(args.candidate) == executable_hashes["candidate"], "original binaries changed")
    order_counts = {"matched_resident_first": sum(order.index("resident") < order.index("cold")
                                                 for order in treatment_order),
                    "matched_cold_first": sum(order.index("cold") < order.index("resident")
                                              for order in treatment_order)}
    require(order_counts["matched_resident_first"] == order_counts["matched_cold_first"],
            "unbalanced matched treatment order")
    summary = {}
    for treatment, names, count in [("resident", ("base", "candidate"), args.rounds),
                                    ("cold", ("base", "candidate"), args.rounds),
                                    ("identical-bytes-control", ("identical-hot", "identical-cold"), args.control_rounds)]:
        arms = {name: [r for r in raw if r["treatment"] == treatment and r["arm"] == name] for name in names}
        require(all(len(rows) == count for rows in arms.values()), "incomplete paired samples")
        first_counts = {name: sum(r["position"] == 0 for r in rows) for name, rows in arms.items()}
        require(all(value == count // 2 for value in first_counts.values()), "unbalanced first-arm counts")
        # Counterbalance each arm inside both parity strata of the alternating
        # resident/cold treatment order, not merely in aggregate.
        parity_counts = {str(parity): {name: sum(r["position"] == 0 and r["round"] % 2 == parity
                                                 for r in rows) for name, rows in arms.items()}
                         for parity in (0, 1)}
        require(all(abs(values[names[0]] - values[names[1]]) <= 1 for values in parity_counts.values()),
                "unbalanced first arm within treatment-order parity")
        left, right = arms.values()
        require([r["round"] for r in left] == [r["round"] for r in right], "unmatched rounds")
        delta = [{"rss_delta_kib": b["maximum_rss_kib"] - a["maximum_rss_kib"]} for a, b in zip(left, right)]
        summary[treatment] = {
            "direction": f"{names[1]} minus {names[0]}",
            "first_arm_counts": first_counts, "first_arm_counts_by_round_parity": parity_counts,
            "arms": {name: {"rss_kib": describe(rows, "maximum_rss_kib"),
                            "wall_ns": describe(rows, "wall_ns"),
                            "count_over_existing_budget": sum(r["maximum_rss_kib"] > REFERENCE_BUDGET_KIB for r in rows)}
                     for name, rows in arms.items()},
            "paired_delta_kib": describe(delta, "rss_delta_kib"),
            "paired_increase_at_least_prior_excess": sum(x["rss_delta_kib"] >= PRIOR_HOSTED_HWM_KIB - REFERENCE_BUDGET_KIB for x in delta),
        }
    with (output / "raw.csv").open("w", newline="") as stream:
        fields = [key for key in raw[0] if key != "state_changes"]
        writer = csv.DictWriter(stream, fieldnames=fields, extrasaction="ignore")
        writer.writeheader()
        writer.writerows(raw)
    report = {
        "claim": "Matched passive first-query diagnostic only; not a rerun or waiver of Memory Budget",
        "base": args.base_sha, "head": args.head_sha,
        "base_version": args.base_version, "head_version": args.head_version,
        "executable_sha256": executable_hashes, "meter_sha256": sha(args.meter),
        "kernel": platform.release(), "platform": platform.platform(), "page_size": mmap.PAGESIZE,
        "cpu_affinity": sorted(os.sched_getaffinity(0)), "static_env": STATIC_ENV, "home_policy": "private restored snapshot",
        "query": "leindex search function --project <FIXTURE>",
        "preparation": "canonical ordinary index/query/reindex/incremental edits only; excludes non-passive phases",
        "scratch_cache_policy": "synced private inodes, mincore verified before every invocation; other kernel caches not forced",
        "order_counts": order_counts, "treatment_order_by_round": treatment_order,
        "baseline_file_sha256": sha(baseline_files[0]), "reference_budget_kib": REFERENCE_BUDGET_KIB,
        "prior_hosted_hwm_kib": PRIOR_HOSTED_HWM_KIB, "normalized_output_sha256": normalized,
        "raw_jsonl_sha256": sha(output / "raw.jsonl"), "raw_csv_sha256": sha(output / "raw.csv"),
        "fixture_state_sha256": sha(output / "fixture-state.json"), "samples": len(raw),
        "summary": summary,
    }
    (output / "diagnostic.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(summary, indent=2))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["baseline", "candidate", "base-fixture", "head-fixture", "base-budget",
                 "head-budget", "meter", "output", "scratch-root"]:
        p.add_argument("--" + name, type=Path, required=True)
    for name in ["base-sha", "head-sha", "base-version", "head-version"]:
        p.add_argument("--" + name, required=True)
    p.add_argument("--rounds", type=int, default=30)
    p.add_argument("--control-rounds", type=int, default=18)
    args = p.parse_args()
    require(4 <= args.control_rounds <= args.rounds and args.control_rounds % 2 == args.rounds % 2 == 0,
            "need even counts for repeated counterbalanced pairs")
    for name, value in vars(args).items():
        if isinstance(value, Path):
            setattr(args, name, value.resolve())
    args.output.mkdir(mode=0o700)
    # The experiment is deliberately isolated outside either checkout.
    require(args.scratch_root.is_dir(), "scratch root must exist")
    with tempfile.TemporaryDirectory(prefix="leindex-passive-rss-", dir=args.scratch_root) as directory:
        run(args, Path(directory))


if __name__ == "__main__":
    main()

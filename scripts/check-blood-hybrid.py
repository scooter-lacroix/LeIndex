#!/usr/bin/env python3
"""Run before/after real text indexing on the same immutable files per state."""
import argparse
from collections import Counter
import hashlib
from itertools import permutations
import json
import math
import os
from pathlib import Path
import platform
import random
from statistics import median
import subprocess


LANGUAGES = (
    ("rs", "fn {name}() {{ let payload = \"common_payload 日本語\"; }}\n"),
    ("py", "def {name}():\n    return 'common_payload 日本語'\n"),
    ("js", "function {name}() {{ return `common_payload 日本語`; }}\n"),
    ("go", "func {name}() string {{ return \"common_payload 日本語\" }}\n"),
    ("c", "const char *{name}(void) {{ return \"common_payload 日本語\"; }}\n"),
    ("rb", "def {name}\n  'common_payload 日本語'\nend\n"),
)


def corpus(root, files):
    for i in range(files):
        ext, template = LANGUAGES[i % len(LANGUAGES)]
        names = (f"fixture_fn_{i:03d}_{line:03d}" for line in range(720 if (i // len(LANGUAGES)) % 3 == 0 else 45))
        (root / f"f{i:03d}.{ext}").write_text("".join(template.format(name=n) for n in names))
    (root / "edited.rs").write_text('// UniqueOldΩ\nfn fixture_fn_edited() {}\n')
    (root / "deleted.rs").write_text('fn fixture_fn_deleted() {}\n')
    (root / "binary.bin").write_bytes(b"\x00common_payload\x00")
    entropy = random.Random(20261229)
    (root / "saturates.txt").write_bytes(bytes(entropy.randrange(32, 127) for _ in range(98_304)))
    (root / "above-limit.txt").write_text("// rust owns oversized inputs\n" * 12_000)


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def invoke(meter, binary, mode, root, index, result, rounds, enable_blood,
           enable_witness=False, force_disable=False):
    environment = os.environ.copy()
    environment.pop("LEINDEX_DISABLE_BLOOD", None)
    environment.pop("LEINDEX_USE_BLOOD", None)
    environment.pop("LEINDEX_BLOOD_WITNESS", None)
    if enable_blood:
        environment["LEINDEX_USE_BLOOD"] = "1"
    if enable_witness:
        environment["LEINDEX_BLOOD_WITNESS"] = "1"
    if force_disable:
        environment["LEINDEX_DISABLE_BLOOD"] = "1"
    metrics = result.with_suffix(".metrics.json")
    with result.open("w+b") as stdout, result.with_suffix(".stderr").open("wb") as stderr:
        completed = subprocess.run([meter, metrics, binary, mode, root, index, str(rounds)],
                                   env=environment, stdout=stdout, stderr=stderr, check=False)
        if completed.returncode:
            raise RuntimeError(f"{binary} {mode} failed ({completed.returncode}): {result}")
        stdout.seek(0)
        rows = json.load(stdout)
    assert len(rows) == rounds, result
    return dict(**json.loads(metrics.read_text()), observations=rows)


def witness(value):
    if isinstance(value, list):
        return [witness(row) for row in value]
    if isinstance(value, dict):
        return {key: witness(val) for key, val in value.items() if key != "ns"}
    return value


def equal_arms(rows):
    reference = witness(next(iter(rows.values()))["observations"][0])
    for arm, record in rows.items():
        for row in record["observations"]:
            if witness(row) != reference:
                raise AssertionError(f"observable result differs from baseline: {arm}")
    return reference


def assert_queries(row, state):
    old, new, common, absent = row["text"]
    exact, missing, page, deleted = row["symbols"]
    assert (bool(old["matches"]), bool(new["matches"])) == (state == "cold", state != "cold")
    assert common["matches"] and not absent["matches"]
    assert exact["total"] == 1 and exact["matches"][0][1:6] == [
        "f000.rs", "fixture_fn_000_000", "function", 1, 1]
    assert missing["total"] == 0 and not missing["matches"]
    assert page["total"] > 200 and len(page["matches"]) == 8
    assert deleted["total"] == (0 if state == "rebuild" else 1)
    if state == "dirty":
        # The saved symbol remains addressable but the removed file must not
        # contribute line numbers, and live text must reflect the unindexed edit.
        assert deleted["matches"][0][4:6] == [0, 0]
        assert new["stats"][2] >= 1


def verify_dispatch(meter, arms, root, out, indexes):
    marker = "LEINDEX_BLOOD_WITNESS "
    counts = {}
    witness_arms = dict(arms, **{"candidate-override": arms["candidate-blood"]})
    for arm, (binary, enable_blood) in witness_arms.items():
        output = out / f"dispatch-{arm}.json"
        index = indexes.get(arm, indexes["candidate-rust"])
        invoke(meter, binary, "build", root, index, output, 1, enable_blood,
               enable_witness=True, force_disable=arm == "candidate-override")
        counts[arm] = dict(Counter(
            line.removeprefix(marker) for line in output.with_suffix(".stderr").read_text().splitlines()
            if line.startswith(marker)))
    eligible = sum(32 * 1024 < path.stat().st_size <= 256 * 1024 for path in root.iterdir())
    assert eligible > 1, "need more than one eligible fixture"
    assert counts["master-rust"] == {}, counts
    assert counts["candidate-rust"] == {"disabled": eligible + 1}, counts
    assert counts["candidate-override"] == counts["candidate-rust"], counts
    assert counts["candidate-blood"] == {
        "completed": eligible - 1, "resumed": 1, "above_limit": 1}, counts
    assert len({digest(path) for path in indexes.values()}) == 1
    return {"eligible_files": eligible, "above_blood_size_limit": 1, "counts": counts,
            "timing": "separate witness-only process; dispatch diagnostics disabled below"}


def relative_gate(runs, faster, slower, minimum, metric):
    ratios = []
    for run in runs:
        medians = {arm: median(metric(row) for row in run[arm]["observations"])
                   for arm in (faster, slower)}
        ratios.append(medians[slower] / max(medians[faster], 1))
    speedup = median(ratios)
    wins = sum(ratio > 1 for ratio in ratios)
    # These are relative, paired evidence levels, not a fragile absolute CI
    # latency assertion. Untested/noisy arms remain explicitly unqualified.
    qualifies = len(ratios) >= 6 and speedup >= minimum and wins >= math.ceil(len(ratios) * 5 / 6)
    phase = "qualified on this cohort" if qualifies else "no consistent advantage demonstrated"
    return dict(qualification=phase, required_median_speedup=minimum,
                required_majority="at least five-sixths of process cohorts", process_speedups=ratios,
                paired_median_speedup=speedup, winning_cohorts=wins)


def distribution(samples):
    order = sorted(samples)
    return {name: order[max(0, math.ceil(fraction * len(order)) - 1)]
            for name, fraction in [("p50_ns", .50), ("p95_ns", .95), ("p99_ns", .99)]}


def run_phase(meter, arms, root, evidence, state, mode, samples, process_repeats, index_paths):
    records = {}
    work = []
    orders = list(permutations(arms))
    for repeat in range(process_repeats):
        order = orders[repeat % len(orders)]
        current = {}
        for arm in order:
            binary, enable_blood = arms[arm]
            current[arm] = invoke(meter, binary, mode, root, index_paths[arm],
                                  evidence / f"{state}-{mode}-{repeat:02d}-{arm}.json",
                                  samples, enable_blood)
        reference = equal_arms(current)
        if mode == "query":
            assert_queries(reference, state)
        work.append(current)
    if mode == "build":
        records["independent_index_sha256"] = {arm: digest(path) for arm, path in index_paths.items()}
        assert len(set(records["independent_index_sha256"].values())) == 1
    records["raw"] = work
    records["percentiles"] = {}
    for arm in arms:
        observations = [row for run in work for row in run[arm]["observations"]]
        if mode == "build":
            records["percentiles"][arm] = distribution([row["ns"] for row in observations])
        else:
            records["percentiles"][arm] = {
                f"{group}:{i}": {"needle": entry["name"], **distribution([
                    row[group][i]["ns"] for row in observations])}
                for group in ("text", "symbols") for i, entry in enumerate(observations[0][group])
            }
    return records


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--base-sha", required=True)
    parser.add_argument("--head-sha", required=True)
    parser.add_argument("--files", type=int, default=144)
    parser.add_argument("--samples", type=int, default=21)
    parser.add_argument("--process-repeats", type=int, default=6)
    args = parser.parse_args()
    if not 1 <= args.samples <= 101 or not 1 <= args.process_repeats <= 11 or not 12 <= args.files <= 999:
        parser.error("files 12–999, samples 1–101, process repeats 1–11")
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    meter_source = Path(__file__).with_name("blood-hybrid-meter.c").resolve()
    meter = out / "wait4-meter"
    subprocess.run([os.environ.get("CC", "cc"), "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror",
                    meter_source, "-o", meter], check=True)
    root = out / "synthetic"
    root.mkdir()
    corpus(root, args.files)
    corpus_hashes = {p.name: digest(p) for p in sorted(root.iterdir())}
    arms = {"master-rust": (args.baseline.resolve(), False),
            "candidate-rust": (args.candidate.resolve(), False),
            "candidate-blood": (args.candidate.resolve(), True)}
    indexes = {arm: out / f"{arm}.idx" for arm in arms}
    report = {"base_sha": args.base_sha, "head_sha": args.head_sha, "host": platform.platform(),
              "cpu_affinity": sorted(os.sched_getaffinity(0)), "initial_corpus": corpus_hashes,
              "meter": {"source_sha256": digest(meter_source), "binary_sha256": digest(meter),
                        "measurement": "native fork/exec wait4; Linux KiB process high-water mark"},
              "binaries": {arm: {"sha256": digest(binary), "bytes": binary.stat().st_size}
                           for arm, (binary, _) in arms.items()},
              "claims": ["actual text-index API", "syntax/graph extraction not timed",
                         "fresh benchmark processes, repeated builds with warm OS cache",
                         "post-edit build is a full text-index rebuild, not incremental PDG",
                         "RSS/CPU/block I/O measured per fresh process, not per query"],
              "runs": {}}
    report["native_dispatch_witness"] = verify_dispatch(meter, arms, root, out, indexes)
    for state, mode in [("cold", "build"), ("cold", "query"), ("dirty", "query"),
                        ("rebuild", "build"), ("rebuild", "query")]:
        if state == "dirty":
            path = root / "edited.rs"
            before = path.stat()
            path.write_text(path.read_text().replace("UniqueOldΩ", "UniqueNewΩ"))
            os.utime(path, ns=(before.st_atime_ns, before.st_mtime_ns))
            (root / "deleted.rs").unlink()
        report["runs"][f"{state}-{mode}"] = run_phase(
            meter, arms, root, out, state, mode, args.samples, args.process_repeats, indexes)
    report["relative_gates"] = {
        "blood_clean_text_index": relative_gate(report["runs"]["cold-build"]["raw"],
            "candidate-blood", "candidate-rust", 1.03, lambda row: row["ns"]),
        "blood_rebuilt_text_index": relative_gate(report["runs"]["rebuild-build"]["raw"],
            "candidate-blood", "candidate-rust", 1.03, lambda row: row["ns"]),
        "rust_exact_symbol": relative_gate(report["runs"]["cold-query"]["raw"],
            "candidate-rust", "master-rust", 1.15, lambda row: row["symbols"][0]["ns"]),
        "rust_missing_symbol": relative_gate(report["runs"]["cold-query"]["raw"],
            "candidate-rust", "master-rust", 1.15, lambda row: row["symbols"][1]["ns"]),
        "rust_paginated_symbol": relative_gate(report["runs"]["cold-query"]["raw"],
            "candidate-rust", "master-rust", 1.15, lambda row: row["symbols"][2]["ns"]),
    }
    report["status"] = "exact output parity, native dispatch and independent semantic witnesses passed"
    (out / "proof.json").write_text(json.dumps(report, indent=2) + "\n")
    print(report["status"])


if __name__ == "__main__":
    main()

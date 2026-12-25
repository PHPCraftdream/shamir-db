#!/usr/bin/env python3
"""CI-only paired run of the one_db cells of storage_fjall_write_worker (#2552).

Builds the candidate's bench file against both checkouts, pins one iteration
count per cell, alternates the two binaries and prints the median ns/op of
each cell and the candidate/baseline ratio, then alternates the throttle
scenario. Advisory: it never fails on a ratio, only on a scenario in which the
bulk-loaded store was not throttled.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess

CRATE_DIR = Path("crates/storage/shamir-storage")
BENCH = "storage_fjall_write_worker"
BENCH_FILE = CRATE_DIR / "benches" / f"{BENCH}.rs"
CELL = re.compile(r"^\s+(one_db/\S+)\s+\d+ iters\s+[\d.]+ ms\s+([\d.]+) ns/op\s*$", re.M)
LIMIT = 1.05
SCENARIO = re.compile(r"^throttle (.*)$", re.M)
SCENARIO_KEYS = ["b_p50_us", "b_p99_us", "b_max_us", "a_total_ms", "a_stalls", "fjall_halts"]


def build(checkout, target):
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    out = subprocess.run(
        ["cargo", "bench", "-p", "shamir-storage", "--bench", BENCH, "--locked",
         "--no-run", "--message-format=json-render-diagnostics"],
        cwd=checkout, env=env, check=True, stdout=subprocess.PIPE, text=True,
    ).stdout
    for line in out.splitlines():
        message = json.loads(line)
        if (message.get("reason") == "compiler-artifact"
                and message["target"]["name"] == BENCH and message.get("executable")):
            return message["executable"]
    raise SystemExit(f"no bench executable for {checkout}")


def run(executable, checkout, scratch, args, timeout=1800):
    """Run one binary with its databases in a directory removed afterwards."""
    shutil.rmtree(scratch, ignore_errors=True)
    scratch.mkdir(parents=True)
    try:
        out = subprocess.run(
            [executable, *args], cwd=checkout / CRATE_DIR, check=True, timeout=timeout,
            env=dict(os.environ, TMPDIR=str(scratch)), stdout=subprocess.PIPE, text=True,
        ).stdout
    finally:
        shutil.rmtree(scratch, ignore_errors=True)
    print(out, flush=True)
    return out


def report(samples):
    lines = ["| cell | baseline ns/op | candidate ns/op | ratio |", "|---|---:|---:|---:|"]
    slower = []
    for cell in samples["baseline"]:
        base = statistics.median(samples["baseline"][cell])
        cand = statistics.median(samples["candidate"][cell])
        ratio = cand / base
        if ratio > LIMIT:
            slower.append(cell)
        lines.append(f"| {cell} | {base:.0f} | {cand:.0f} | {ratio:.3f} |")
    lines.append("")
    lines.append(f"Cells slower by more than 5 %: {', '.join(slower) or 'none'}")
    return "\n".join(lines) + "\n"


def throttle(binaries, checkouts, scratch, work, pairs):
    """Alternate the scenario; return its markdown table."""
    runs = {side: [] for side in checkouts}
    for pair in range(pairs):
        order = ["baseline", "candidate"] if pair % 2 == 0 else ["candidate", "baseline"]
        for side in order:
            print(f"== throttle pair {pair + 1}: {side}", flush=True)
            out = run(binaries[side], checkouts[side], scratch, ["throttle_scenario"], timeout=200)
            fields = dict(f.split("=", 1) for f in SCENARIO.search(out).group(1).split())
            runs[side].append({key: int(fields[key]) for key in SCENARIO_KEYS})
        (work / "throttle.json").write_text(json.dumps(runs, indent=2) + "\n")
    lines = [f"Throttled store A, paced inserts into store B, median of {pairs} runs:", "",
             "| value | baseline | baseline min..max | candidate | ratio |",
             "|---|---:|---:|---:|---:|"]
    worse = []
    for key in SCENARIO_KEYS:
        old = [r[key] for r in runs["baseline"]]
        base = statistics.median(old)
        cand = statistics.median(r[key] for r in runs["candidate"])
        ratio = f"{cand / base:.3f}" if base else "-"
        lines.append(f"| {key} | {base:.0f} | {min(old)}..{max(old)} | {cand:.0f} | {ratio} |")
        if key in ("b_p50_us", "b_p99_us") and cand > max(old):
            worse.append(key)
    lines.append("")
    lines.append(f"Neighbour worse than every baseline run: {', '.join(worse) or 'no'}")
    return "\n".join(lines) + "\n"


def publish(work, text):
    with open(work / "report.md", "a", encoding="utf-8") as handle:
        handle.write(text)
    print(text, flush=True)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as handle:
            handle.write(text)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--pairs", type=int, default=5)
    parser.add_argument("--throttle-pairs", type=int, default=3)
    parser.add_argument("--calibrate-secs", type=float, default=2.0)
    args = parser.parse_args()
    if args.pairs < 5 or args.throttle_pairs < 3:
        raise SystemExit("at least 5 pairs, and 3 of the throttle scenario")

    checkouts = {"baseline": args.baseline.resolve(), "candidate": args.candidate.resolve()}
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    scratch = work / "scratch"
    shutil.copyfile(checkouts["candidate"] / BENCH_FILE, checkouts["baseline"] / BENCH_FILE)
    binaries = {side: build(path, work / f"target-{side}") for side, path in checkouts.items()}

    run(binaries["baseline"], checkouts["baseline"], scratch,
        ["--calibrate", str(args.calibrate_secs), "one_db"])
    shutil.copyfile(checkouts["baseline"] / "bench-iters.txt",
                    checkouts["candidate"] / "bench-iters.txt")

    samples = {side: {} for side in checkouts}
    for pair in range(args.pairs):
        order = ["baseline", "candidate"] if pair % 2 == 0 else ["candidate", "baseline"]
        for side in order:
            print(f"== pair {pair + 1}: {side}", flush=True)
            cells = CELL.findall(run(binaries[side], checkouts[side], scratch, ["one_db"]))
            if len(cells) != 12:
                raise SystemExit(f"expected 12 cells, got {len(cells)}")
            for cell, ns in cells:
                samples[side].setdefault(cell, []).append(float(ns))
        (work / "samples.json").write_text(json.dumps(samples, indent=2) + "\n")

    (work / "report.md").write_text("")
    publish(work, report(samples) + "\n")
    publish(work, throttle(binaries, checkouts, scratch, work, args.throttle_pairs))


if __name__ == "__main__":
    main()

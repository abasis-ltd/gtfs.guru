#!/usr/bin/env python3
"""Compare two release CLIs on identical feeds, alternating their run order."""

import argparse
import hashlib
import json
import os
import platform
import statistics
import subprocess
import sys
from datetime import date
from pathlib import Path

from real_world_parity import read_outputs, run_measured


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--threads", type=int, default=8)
    parser.add_argument(
        "--validation-date", type=date.fromisoformat, default=date.today(),
        help="Validation date in YYYY-MM-DD format (default: today)",
    )
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("feeds", type=Path, nargs="+")
    args = parser.parse_args()
    if args.runs < 1 or args.threads < 1:
        parser.error("runs and threads must be positive")
    if len({feed.stem for feed in args.feeds}) != len(args.feeds):
        parser.error("feed archives must have distinct filenames without their extensions")
    binaries = {
        "baseline": args.baseline.resolve(strict=True),
        "candidate": args.candidate.resolve(strict=True),
    }
    validation_date = args.validation_date.isoformat()
    validated_at = f"{validation_date}T12:00:00Z"
    args.out_dir.mkdir(parents=True, exist_ok=True)
    results = {
        "commit": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "source_diff_sha256": hashlib.sha256(subprocess.check_output(
            ["git", "diff", "HEAD", "--", "crates", "Cargo.toml"])).hexdigest(),
        "cargo_lock_sha256": sha256(Path("Cargo.lock")),
        "platform": platform.platform(),
        "validation_date": validation_date,
        "threads": args.threads,
        "runs": args.runs,
        "binaries": {k: {"path": str(v), "sha256": sha256(v)} for k, v in binaries.items()},
        "feeds": [],
    }
    env = dict(os.environ, RAYON_NUM_THREADS=str(args.threads))
    for feed in args.feeds:
        row = {"feed": str(feed), "sha256": sha256(feed), "samples": []}
        expected = None
        # Round zero warms both binaries and the feed's page cache.
        for round_index in range(args.runs + 1):
            order = list(binaries)
            if round_index % 2:
                order.reverse()
            for label in order:
                out = args.out_dir / feed.stem / label
                # Avoid accepting a stale report if a later invocation fails.
                for name in ("report.json", "system_errors.json"):
                    (out / name).unlink(missing_ok=True)
                command = [
                    str(binaries[label]), "-i", str(feed.resolve()), "-o", str(out),
                    "--skip_validator_update", "--date", validation_date,
                    "--validated-at", validated_at, "--threads", str(args.threads),
                ]
                sample = run_measured(command, 600, out / "run.log", env)
                facts = read_outputs(out)
                if sample["crashed"] or not facts["report_read"] or facts["parse_failures"]:
                    raise RuntimeError(f"{feed} / {label}: failed validation: {sample}, {facts}")
                fingerprint = {k: facts[k] for k in
                               ("fingerprint", "features", "system_errors", "parse_failures")}
                if expected is None:
                    expected = fingerprint
                if fingerprint != expected:
                    raise RuntimeError(f"{feed} / {label}: validation output changed")
                print(f"{feed.name} round={round_index} {label}: "
                      f"{sample['wall_seconds']:.3f}s {sample['peak_rss_mb']:.1f} MiB", flush=True)
                if round_index:
                    row["samples"].append(dict(sample, toolchain=label, round=round_index))
        with (args.out_dir / feed.stem / "comparison.log").open("w") as log:
            subprocess.run(
                [sys.executable, str(Path(__file__).with_name("compare_reports.py")),
                 str(args.out_dir / feed.stem / "baseline"),
                 str(args.out_dir / feed.stem / "candidate"),
                 "--strip-runtime-fields", "--skip-html", "--ignore-notice-order",
                 "--sort-summary-arrays", "--float-precision", "12"],
                stdout=log, stderr=subprocess.STDOUT, check=True,
            )
        row["outputs_equal"] = True
        row["medians"] = {
            label: {key: statistics.median(s[key] for s in row["samples"] if s["toolchain"] == label)
                    for key in ("wall_seconds", "peak_rss_mb")}
            for label in binaries
        }
        row["wall_change_percent"] = 100 * (
            row["medians"]["candidate"]["wall_seconds"] /
            row["medians"]["baseline"]["wall_seconds"] - 1)
        results["feeds"].append(row)
        (args.out_dir / "results.json").write_text(json.dumps(results, indent=2) + "\n")
        print(f"{feed.name}: {row['wall_change_percent']:+.2f}% wall time", flush=True)


if __name__ == "__main__":
    main()

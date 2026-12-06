#!/usr/bin/env python3
"""Replay controlled updates to the pinned King County Alerts feed through Rust and Java."""
import argparse
from datetime import datetime
import os
from pathlib import Path
import shutil
import tempfile

from google.transit.gtfs_realtime_pb2 import FeedMessage

from rt_parity import (
    ARCHIVE, JAVA_CACHE, MANIFEST, OUT_DIR, ROOT, input_paths, java_jar, read_json,
    run_logged, write_json,
)


def frames(original):
    """Keep entity order and all unrelated fields of the 78-alert capture."""
    yield "original", original, None
    feed = FeedMessage.FromString(original)
    if feed.SerializeToString() != original:
        raise ValueError("the protobuf bindings did not round-trip the frozen snapshot")
    feed.entity[0].alert.active_period[0].end += 1
    changed = feed.SerializeToString()
    yield "same-timestamp", changed, "E017"
    yield "duplicate", changed, None
    feed.header.timestamp -= 1
    yield "rewind", feed.SerializeToString(), "E018"
    yield "advancing", changed, None


def check(args):
    manifest = read_json(MANIFEST)
    case = next(c for c in manifest["cases"] if c["id"] == "king-county-metro-alerts")
    out = args.out_dir.resolve()
    out.mkdir(parents=True, exist_ok=True)
    comparison = out / "comparison.json"
    comparison.unlink(missing_ok=True)
    jar = java_jar(manifest["java"], JAVA_CACHE, out)
    binary = args.bin.resolve()
    rules = {"E017": "rt_changed_feed_same_timestamp", "E018": "rt_header_timestamp_decreased"}
    captured = datetime.fromisoformat(case["captured_at"])
    results = []
    with input_paths(manifest["cases"], ROOT / "benchmark-feeds", args.archive) as paths, tempfile.TemporaryDirectory() as temp:
        inputs = paths[case["id"]]
        samples = []
        for index, (name, body, expected) in enumerate(frames(inputs["realtime"].read_bytes())):
            path = Path(temp) / f"{index:02}-{name}.pb"
            path.write_bytes(body)
            # Java's batch reader uses increasing file mtimes as capture order.
            at = captured.timestamp() + index
            os.utime(path, (at, at))
            samples.append((name, path, expected, datetime.fromtimestamp(at, captured.tzinfo)))

        run_logged(["java", "-Xmx2g", "-jar", jar, "-gtfs", inputs["schedule"],
                    "-gtfsRealtimePath", temp], out / "java.log", 180)
        previous = None
        for name, path, expected, at in samples:
            command = [binary, "rt", "-i", inputs["schedule"], "--rt", path,
                       "--rt-at", at.isoformat(), "--stdout"]
            if previous is not None:
                command.extend(["--previous-rt", previous])
            rust_file = out / f"{name}.rust.json"
            with rust_file.open("w") as stream:
                run_logged(command, out / f"{name}.rust.log", 120, stdout=stream)
            report = read_json(rust_file)
            actual = {n["code"]: n["totalNotices"] for n in report["notices"] if n["code"].startswith("rt_")}
            expected_rust = case["rust"].copy()
            if expected:
                expected_rust[rules[expected]] = 1
            if actual != expected_rust:
                raise ValueError(f"{name}: Rust expected {expected_rust}, got {actual}")

            java_file = path.with_suffix(".pb.results.json")
            saved = out / f"{name}.java.json"
            if name == "duplicate":
                saved.unlink(missing_ok=True)
                if java_file.exists():
                    raise ValueError("Java unexpectedly validated the duplicate snapshot")
                java = "skipped duplicate"
            else:
                shutil.copyfile(java_file, saved)
                java = {n["errorMessage"]["validationRule"]["errorId"]: len(n["occurrenceList"])
                        for n in read_json(saved)}
                expected_java = case["java"].copy()
                if expected:
                    expected_java[expected] = 1
                if java != expected_java:
                    raise ValueError(f"{name}: Java expected {expected_java}, got {java}")
            results.append({"case": name, "expected_rule": expected, "rust": actual, "java": java})
            print(f"{name}: PASS", flush=True)
            previous = path
    write_json(comparison, {"java_revision": manifest["java"]["revision"], "cases": results})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, default=ARCHIVE)
    parser.add_argument("--bin", type=Path, default=ROOT / "target/release/gtfs-guru")
    parser.add_argument("--out-dir", type=Path, default=OUT_DIR / "sequences")
    check(parser.parse_args())

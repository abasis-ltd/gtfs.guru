#!/usr/bin/env python3
"""Verify frozen GTFS-Realtime snapshots and compare against pinned MobilityData Java."""

import argparse
from contextlib import contextmanager
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import zipfile


ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "scripts/rt_parity/corpus.json"
INPUT_DIR = ROOT / "benchmark-feeds"
ARCHIVE = INPUT_DIR / "rt-parity-2026-12-06.zip"
OUT_DIR = INPUT_DIR / "rt-parity-actual"
JAVA_CACHE = INPUT_DIR / "rt-parity-tools"
INPUT_KINDS = ("schedule", "realtime")


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8"))


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def verify_blob(source, pin, name, destination=None):
    digest = hashlib.sha256()
    remaining = pin["bytes"]
    while remaining:
        block = source.read(min(remaining, 1024 * 1024))
        if not block:
            raise ValueError(f"{name}: expected {pin['bytes']} bytes")
        digest.update(block)
        remaining -= len(block)
        if destination is not None:
            destination.write(block)
    if source.read(1):
        raise ValueError(f"{name}: expected {pin['bytes']} bytes")
    if digest.hexdigest() != pin["sha256"]:
        raise ValueError(f"{name}: SHA-256 differs from the frozen snapshot")


def archive_member(case, kind):
    filename = "static.zip" if kind == "schedule" else Path(case[kind]["path"]).name
    return f"{case['id']}/{filename}"


def verify_local(cases, input_dir):
    for case in cases:
        for kind in INPUT_KINDS:
            pin = case[kind]
            path = input_dir / pin["path"]
            with path.open("rb") as input_file:
                verify_blob(input_file, pin, str(path))


def pack(cases, input_dir, output):
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        path = Path(temp) / "corpus.zip"
        with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as archive:
            for case in cases:
                for kind in INPUT_KINDS:
                    pin = case[kind]
                    name = archive_member(case, kind)
                    with (input_dir / pin["path"]).open("rb") as input_file:
                        with archive.open(name, "w") as member:
                            verify_blob(input_file, pin, name, member)
        path.replace(output)


@contextmanager
def input_paths(cases, input_dir, archive):
    if archive is None:
        verify_local(cases, input_dir)
        yield {
            case["id"]: {kind: input_dir / case[kind]["path"] for kind in INPUT_KINDS}
            for case in cases
        }
        return

    expected = {archive_member(case, kind) for case in cases for kind in INPUT_KINDS}
    with tempfile.TemporaryDirectory(prefix="gtfs-rt-corpus-") as temp:
        paths = {}
        with zipfile.ZipFile(archive) as source:
            names = source.namelist()
            if set(names) != expected or len(names) != len(expected):
                raise ValueError(f"{archive}: expected exactly the pinned corpus files")
            for case in cases:
                paths[case["id"]] = {}
                for kind in INPUT_KINDS:
                    name = archive_member(case, kind)
                    pin = case[kind]
                    destination = Path(temp) / name
                    destination.parent.mkdir(exist_ok=True)
                    with source.open(name) as member, destination.open("wb") as target:
                        verify_blob(member, pin, name, target)
                    paths[case["id"]][kind] = destination
        yield paths


def run_logged(command, log_path, timeout, *, cwd=None, stdout=None):
    with log_path.open("w", encoding="utf-8") as log:
        try:
            subprocess.run(
                command, cwd=cwd, check=True, timeout=timeout,
                stdout=stdout if stdout is not None else log,
                stderr=log if stdout is not None else subprocess.STDOUT,
            )
        except (OSError, subprocess.SubprocessError) as error:
            raise ValueError(f"{command[0]} failed ({error}); see {log_path}") from error


def java_jar(pin, cache, out_dir):
    revision = pin["revision"]
    cache.mkdir(parents=True, exist_ok=True)
    jar = cache / f"gtfs-realtime-validator-{revision}.jar"
    if jar.is_file():
        return jar

    with tempfile.TemporaryDirectory(dir=cache) as temp:
        source = Path(temp)
        for command in [
            ["git", "init", "--quiet"],
            ["git", "fetch", "--quiet", "--depth=1", pin["repository"], revision],
            ["git", "checkout", "--quiet", "--detach", "FETCH_HEAD"],
        ]:
            run_logged(command, out_dir / "java-source.log", 120, cwd=source)
        head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=source, text=True).strip()
        if head != revision:
            raise ValueError(f"Java validator checkout is {head}, expected {revision}")
        run_logged([
            "mvn", "-B", "-ntp", "-DskipTests", "-pl", "gtfs-realtime-validator-lib", "-am", "package",
        ], out_dir / "java-build.log", 900, cwd=source)
        jars = list((source / "gtfs-realtime-validator-lib/target").glob("*-withAllDependencies.jar"))
        if len(jars) != 1:
            raise ValueError("Maven did not produce exactly one runnable realtime validator JAR")
        jars[0].replace(jar)
    return jar


def canonical_mapping(schema):
    mapping = {}
    for code, spec in schema.items():
        rule = spec.get("canonicalRuleId")
        if code.startswith("rt_") and rule:
            if rule in mapping:
                raise ValueError(f"{rule} maps to both {mapping[rule]} and {code}")
            mapping[rule] = code
    expected = {"E022": "rt_non_increasing_stop_times", "W009": "rt_missing_schedule_relationship"}
    if any(mapping.get(rule) != code for rule, code in expected.items()):
        raise ValueError("the E022 and W009 mappings are missing from the exported CLI notice schema")
    return mapping


def count_changes(expected, actual):
    return {
        code: {"expected": expected.get(code, 0), "actual": actual.get(code, 0)}
        for code in sorted(expected.keys() | actual.keys())
        if expected.get(code, 0) != actual.get(code, 0)
    }


def compare(case, mapping, rust, java):
    issues = {}
    changed_rust = count_changes(case["rust"], rust)
    if changed_rust:
        issues["rust_counts"] = changed_rust
    if java is None:
        return issues, {}

    changed_java = count_changes(case["java"], java)
    if changed_java:
        issues["java_counts"] = changed_java
    paired = {rule: {"rust": rust.get(code, 0), "java": java.get(rule, 0)} for rule, code in mapping.items()}
    differences = {rule: counts for rule, counts in paired.items() if counts["rust"] != counts["java"]}
    expected = {
        rule: {side: entry[side] for side in ("rust", "java")}
        for rule, entry in case["expected_differences"].items()
    }
    if differences != expected:
        issues["parity"] = {"expected": expected, "actual": differences}
    return issues, differences


def run_case(case, inputs, out, binary, jar, mapping, alerts=None):
    out.mkdir(exist_ok=True)
    for artifact in ("java.json", "java.log"):
        (out / artifact).unlink(missing_ok=True)
    rust_path = out / "rust.json"
    command = [
        binary, "rt", "--input", inputs["schedule"], "--rt", inputs["realtime"],
        "--rt-at", case["captured_at"], "--stdout",
    ]
    if alerts is not None:
        command.extend(["--rt-alerts", alerts])
    with rust_path.open("w", encoding="utf-8") as result:
        run_logged(command, out / "rust.log", 120, stdout=result)

    report = read_json(rust_path)
    summary = report["summary"]["realtime"]
    if summary["scheduleStatus"] != "checked" or summary["entityCount"] != case["entity_count"]:
        raise ValueError(f"expected a checked schedule with {case['entity_count']} entities, got {summary}")
    rust = {
        notice["code"]: notice["totalNotices"]
        for notice in report["notices"] if notice["code"].startswith("rt_")
    }

    java = None
    if jar is not None:
        with tempfile.TemporaryDirectory(prefix="gtfs-rt-java-") as temp:
            pb = Path(temp) / "snapshot.pb"
            shutil.copyfile(inputs["realtime"], pb)
            at = datetime.fromisoformat(case["captured_at"]).timestamp()
            os.utime(pb, (at, at))
            run_logged([
                "java", "-Xmx2g", "-jar", jar, "-gtfs", inputs["schedule"], "-gtfsRealtimePath", temp,
            ], out / "java.log", 120)
            java_report = pb.with_suffix(".pb.results.json")
            shutil.copyfile(java_report, out / "java.json")
        java = {
            notice["errorMessage"]["validationRule"]["errorId"]: len(notice["occurrenceList"])
            for notice in read_json(out / "java.json")
        }
    issues, differences = compare(case, mapping, rust, java)
    return {"id": case["id"], "rust": rust, "java": java, "differences": differences, "issues": issues}


def check(manifest, args):
    cases = manifest["cases"]
    cases_by_id = {case["id"]: case for case in cases}
    out = args.out_dir.resolve()
    out.mkdir(parents=True, exist_ok=True)
    binary = args.bin.resolve()
    if not binary.is_file():
        raise ValueError(f"validator binary missing: {binary}; run cargo build --release -p gtfs-guru")
    with input_paths(cases, args.input_dir.resolve(), args.archive) as paths:
        run_logged([binary, "--export-notices-schema", "-o", out], out / "schema.log", 120)
        mapping = canonical_mapping(read_json(out / "notice_schema.json"))
        jar = java_jar(manifest["java"], args.java_cache.resolve(), out) if args.mode == "full" else None
        results = []
        for case in cases:
            case_id = case["id"]
            try:
                alerts = None
                if "alerts_case" in case:
                    companion = cases_by_id[case["alerts_case"]]
                    if (companion["captured_at"] != case["captured_at"]
                            or companion["schedule"]["sha256"] != case["schedule"]["sha256"]):
                        raise ValueError(f"{companion['id']}: expected the same capture and schedule")
                    alerts = paths[companion["id"]]["realtime"]
                result = run_case(case, paths[case_id], out / case_id, binary, jar, mapping, alerts)
            except (OSError, ValueError, KeyError) as error:
                result = {"id": case_id, "issues": {"execution": str(error)}}
            results.append(result)
            if result["issues"]:
                print(f"{case_id}: FAIL {json.dumps(result['issues'], sort_keys=True)}", flush=True)
            else:
                print(f"{case_id}: PASS ({len(result['differences'])} expected differences)", flush=True)

    write_json(out / "comparison.json", {
        "mode": args.mode, "java_revision": manifest["java"]["revision"] if jar else None, "cases": results,
    })
    print(f"Results: {out / 'comparison.json'}")
    return 2 if any(case["issues"] for case in results) else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    bundle = sub.add_parser("pack", help="bundle the original snapshot files after checking their pins")
    bundle.add_argument("--input-dir", type=Path, default=INPUT_DIR)
    bundle.add_argument("--output", type=Path, default=ARCHIVE)
    run = sub.add_parser("check", help="run the regression gate")
    run.add_argument("--mode", choices=["full", "self"], default="full")
    run.add_argument("--bin", type=Path, default=Path(os.environ.get("GTFS_VALIDATOR_BIN", ROOT / "target/release/gtfs-guru")))
    run.add_argument("--input-dir", type=Path, default=INPUT_DIR)
    run.add_argument("--archive", type=Path, help="read a portable corpus archive instead of local snapshots")
    run.add_argument("--out-dir", type=Path, default=OUT_DIR)
    run.add_argument("--java-cache", type=Path, default=JAVA_CACHE)
    args = parser.parse_args()
    try:
        manifest = read_json(MANIFEST)
        if manifest["schema_version"] != 1:
            raise ValueError("unsupported corpus manifest format")
        if args.command == "pack":
            pack(manifest["cases"], args.input_dir, args.output)
            print(args.output.resolve())
            return 0
        return check(manifest, args)
    except (OSError, ValueError, KeyError, zipfile.BadZipFile) as error:
        print(f"RT parity: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())

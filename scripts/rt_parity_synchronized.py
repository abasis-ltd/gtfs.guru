#!/usr/bin/env python3
"""Verify the combined Puget Sound report with the original and a changed vehicle ID."""

import argparse
from pathlib import Path
import tempfile

from google.transit.gtfs_realtime_pb2 import FeedMessage

from rt_parity import (
    ARCHIVE, INPUT_DIR, MANIFEST, OUT_DIR, ROOT, input_paths, read_json,
    run_logged, verify_blob, write_json,
)


CAPTURED_AT = "2026-12-05T18:34:30Z"
TRIP_UPDATES_PIN = {
    "bytes": 905103,
    "sha256": "10a42e63af10f7755d5668437c74bdc0af87d99b1c03de40db1d9831bee2837e",
}
TRIP_ID = "689966421"
ORIGINAL_ID = "7050"
CHANGED_ID = "different-vehicle"
RULE = "rt_vehicle_id_pairing_mismatch"
ATTRIBUTION = "Transit scheduling, geographic, and real-time data provided by permission of King County"


def expect(label, actual, expected):
    if actual != expected:
        raise ValueError(f"{label}: expected {expected!r}, got {actual!r}")


def change_vehicle_id(original, destination):
    feed = FeedMessage.FromString(original.read_bytes())
    matches = [
        (index, entity.vehicle.vehicle)
        for index, entity in enumerate(feed.entity)
        if entity.vehicle.trip.trip_id == TRIP_ID and entity.vehicle.vehicle.id == ORIGINAL_ID
    ]
    expect("Vehicle Positions records chosen for mutation", len(matches), 1)
    index, vehicle = matches[0]
    vehicle.id = CHANGED_ID
    destination.write_bytes(feed.SerializeToString())
    return f"entity[{index}].vehicle.vehicle.id"


def check_report(report, changed, trip_updates, positions, position_path):
    realtime = report["summary"]["realtime"]
    expect("Schedule status", realtime["scheduleStatus"], "checked")
    expect("Combined entity count", realtime["entityCount"], 1385)
    expect("Streams", [(s["role"], s["entityCount"], s["timestamp"]) for s in realtime["streams"]], [
        ("tripUpdates", 905, 1796495640),
        ("vehiclePositions", 402, 1796495640),
        ("serviceAlerts", 78, 1796495598),
    ])
    expect("Applied detours", [(d["alertId"], d["positionCount"]) for d in realtime["detours"]],
           [("98487", 2)])
    pairs = realtime["vehicleIdConsistency"]
    expect("Vehicle ID consistency", pairs, {
        "comparedPairs": 402,
        "matchingPairs": 401 if changed else 402,
        "mismatchedPairs": int(changed),
        "pairsMissingVehicleId": 0,
        "unpairedTripUpdates": 496,
        "unpairedVehiclePositions": 0,
        "skippedTripUpdates": 7,
        "skippedVehiclePositions": 0,
        "ambiguousTripIds": 0,
        "headerSkewSeconds": 0,
    })
    errors = [n for n in report["notices"] if n["code"] == RULE]
    expect("E047 groups", len(errors), int(changed))
    result = {"vehicle_id_consistency": pairs, "E047": 0}
    if changed:
        group = errors[0]
        expect("E047 severity", group["severity"], "ERROR")
        expect("E047 notices", group["totalNotices"], 1)
        expect("E047 evidence samples", len(group["sampleNotices"]), 1)
        evidence = group["sampleNotices"][0]
        expected = {
            "tripId": TRIP_ID,
            "vehicleId": ORIGINAL_ID,
            "relatedVehicleId": CHANGED_ID,
            "filename": str(trip_updates),
            "relatedFilename": str(positions),
            "relatedEntityPath": position_path,
        }
        expect("E047 evidence", {key: evidence.get(key) for key in expected}, expected)
        update_path = evidence["entityPath"]
        update_feed = FeedMessage.FromString(trip_updates.read_bytes())
        update_indices = [
            index for index, entity in enumerate(update_feed.entity)
            if entity.trip_update.trip.trip_id == TRIP_ID and entity.trip_update.vehicle.id == ORIGINAL_ID
        ]
        expect("E047 Trip Updates record", len(update_indices), 1)
        expect("E047 Trip Updates field", update_path, f"entity[{update_indices[0]}].trip_update.vehicle.id")
        result.update({"E047": group["totalNotices"], "evidence": evidence})
    return result


def check(args):
    trip_updates = args.trip_updates.resolve()
    with trip_updates.open("rb") as source:
        verify_blob(source, TRIP_UPDATES_PIN, str(trip_updates))
    out = args.out_dir.resolve()
    out.mkdir(parents=True, exist_ok=True)
    comparison = out / "comparison.json"
    comparison.unlink(missing_ok=True)
    (out / "README.txt").write_text(f"{ATTRIBUTION}\n", encoding="utf-8")
    results = {}
    cases = read_json(MANIFEST)["cases"]
    with input_paths(cases, INPUT_DIR, args.archive) as paths, tempfile.TemporaryDirectory() as temp:
        inputs = paths["king-county-metro-vehiclepositions"]
        alerts = paths["king-county-metro-alerts"]["realtime"]
        original_positions = inputs["realtime"]
        changed_positions = Path(temp) / "changed-positions.pb"
        position_path = change_vehicle_id(original_positions, changed_positions)
        for name, positions in [("original", original_positions), ("changed-vehicle-id", changed_positions)]:
            report_dir = out / name
            command = [
                args.bin.resolve(), "rt", "-i", inputs["schedule"],
                "--trip-updates", trip_updates, "--vehicle-positions", positions,
                "--service-alerts", alerts, "--rt-at", CAPTURED_AT, "-o", report_dir,
            ]
            run_logged(command, out / f"{name}.log", 120)
            report = read_json(report_dir / "report.json")
            results[name] = check_report(report, positions == changed_positions, trip_updates, positions, position_path)
            result = results[name]
            print(f"{name}: PASS ({result['vehicle_id_consistency']['matchingPairs']} matches, {result['E047']} E047)",
                  flush=True)
    write_json(comparison, {"captured_at": CAPTURED_AT, "cases": results})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, default=ARCHIVE)
    parser.add_argument("--trip-updates", type=Path, required=True)
    parser.add_argument("--bin", type=Path, default=ROOT / "target/release/gtfs-guru")
    parser.add_argument("--out-dir", type=Path, default=OUT_DIR / "synchronized")
    check(parser.parse_args())

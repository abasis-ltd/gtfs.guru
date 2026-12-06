#!/usr/bin/env python3
"""Offline tests of the frozen realtime parity gate."""

import hashlib
from pathlib import Path
import tempfile
import unittest
import zipfile

from rt_parity import MANIFEST, canonical_mapping, compare, input_paths, pack, read_json


W009 = "rt_missing_schedule_relationship"
E022 = "rt_non_increasing_stop_times"
RULES = {"E022": E022, "W009": W009}


class ParityTest(unittest.TestCase):
    def setUp(self):
        manifest = read_json(MANIFEST)
        self.cases = {case["id"]: case for case in manifest["cases"]}

    def test_only_exact_w009_differences_are_accepted(self):
        for case_id, rust_count, java_count in [
            ("king-county-metro", 1422, 1403), ("malaga", 488, 483),
        ]:
            with self.subTest(case_id=case_id):
                case = self.cases[case_id]
                rust, java = case["rust"], case["java"]
                issues, diffs = compare(case, RULES, rust, java)
                self.assertEqual(issues, {})
                self.assertEqual(diffs["W009"], {"rust": rust_count, "java": java_count})

                issues, _ = compare(case, RULES, {**rust, W009: rust_count + 1}, java)
                self.assertIn("parity", issues)

                # The same numerical delta does not make changed counts acceptable.
                issues, _ = compare(
                    case, RULES, {**rust, W009: rust_count + 1}, {**java, "W009": java_count + 1},
                )
                self.assertEqual(set(issues), {"rust_counts", "java_counts", "parity"})

                issues, _ = compare(case, RULES, {**rust, W009: java_count}, java)
                self.assertIn("parity", issues)

    def test_controlled_mutations_add_exactly_one_notice(self):
        for feed, rule, code in [
            ("vehiclepositions", "E027", "rt_invalid_vehicle_bearing"),
            ("alerts", "E001", "rt_invalid_posix_time"),
        ]:
            with self.subTest(feed=feed):
                original = self.cases[f"king-county-metro-{feed}"]
                mutated = self.cases[f"{original['id']}-mutated"]
                self.assertEqual(mutated["mutation"]["original"], original["id"])
                self.assertEqual(mutated["mutation"]["rule"], rule)
                for key in ("schedule", "captured_at", "entity_count"):
                    self.assertEqual(original[key], mutated[key])
                for side, key in [("rust", code), ("java", rule)]:
                    expected = original[side].copy()
                    expected[key] = expected.get(key, 0) + 1
                    self.assertEqual(mutated[side], expected)

    def test_vehicle_geometry_differences_are_pinned_to_the_alert_snapshot(self):
        rules = {
            "E028": "rt_vehicle_outside_coverage",
            "E029": "rt_vehicle_off_trip_shape",
            "E045": "rt_stop_sequence_mismatch",
        }
        for case_id in ("king-county-metro-vehiclepositions", "king-county-metro-vehiclepositions-mutated"):
            with self.subTest(case_id=case_id):
                case = self.cases[case_id]
                self.assertEqual(case["alerts_case"], "king-county-metro-alerts")
                issues, diffs = compare(case, rules, case["rust"], case["java"])
                self.assertEqual(issues, {})
                self.assertEqual(diffs["E029"], {"rust": 2, "java": 6})
                self.assertNotIn("E028", diffs)
                without_alerts = {**case["rust"], rules["E029"]: 4}
                issues, _ = compare(case, rules, without_alerts, case["java"])
                self.assertEqual(set(issues), {"rust_counts", "parity"})

    def test_equal_but_changed_counts_are_rejected(self):
        case = self.cases["king-county-metro"]
        issues, _ = compare(case, RULES, {**case["rust"], E022: 29}, {**case["java"], "E022": 29})
        self.assertEqual(set(issues), {"rust_counts", "java_counts"})

    def test_new_difference_is_rejected(self):
        case = self.cases["adelaide"]
        issues, _ = compare(case, RULES, case["rust"], {**case["java"], "E022": 1})
        self.assertEqual(issues["parity"]["actual"], {"E022": {"rust": 0, "java": 1}})

    def test_rust_only_check_does_not_read_java_results(self):
        case = self.cases["malaga"]
        self.assertEqual(compare(case, RULES, case["rust"], None), ({}, {}))
        issues, _ = compare(case, RULES, {}, None)
        self.assertEqual(set(issues), {"rust_counts"})

    def test_missing_and_duplicate_rule_mappings_are_rejected(self):
        schema = {code: {"canonicalRuleId": rule} for rule, code in RULES.items()}
        self.assertEqual(canonical_mapping(schema), RULES)
        with self.assertRaisesRegex(ValueError, "missing"):
            canonical_mapping({W009: {"canonicalRuleId": "W009"}})
        with self.assertRaisesRegex(ValueError, "maps to both"):
            canonical_mapping({**schema, "rt_duplicate": {"canonicalRuleId": "W009"}})


class ArchiveTest(unittest.TestCase):
    def test_pack_and_read_verify_exact_snapshot_bytes(self):
        case = {"id": "test"}
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            originals = {"schedule": b"schedule", "realtime": b"realtime"}
            for kind, body in originals.items():
                (path / kind).write_bytes(body)
                case[kind] = {"path": kind, "sha256": hashlib.sha256(body).hexdigest(), "bytes": len(body)}
            archive = path / "corpus.zip"
            pack([case], path, archive)
            with input_paths([case], path, archive) as inputs:
                self.assertEqual({kind: file.read_bytes() for kind, file in inputs["test"].items()}, originals)

            # A same-size replacement must fail independently of its ZIP CRC.
            with zipfile.ZipFile(archive, "w") as replacement:
                replacement.writestr("test/static.zip", originals["schedule"])
                replacement.writestr("test/realtime", b"modified")
            with self.assertRaisesRegex(ValueError, "SHA-256 differs"):
                with input_paths([case], path, archive):
                    self.fail("unverified archive reached the validator")

    def test_extra_or_missing_archive_members_are_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            archive = Path(temp) / "corpus.zip"
            with zipfile.ZipFile(archive, "w") as source:
                source.writestr("unexpected.txt", b"snapshot")
            with self.assertRaisesRegex(ValueError, "expected exactly"):
                with input_paths([{"id": "test", "realtime": {"path": "alerts.pb"}}], Path(temp), archive):
                    self.fail("unexpected archive reached the validator")


if __name__ == "__main__":
    unittest.main()

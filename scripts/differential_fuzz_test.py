#!/usr/bin/env python3
"""Offline tests for the comparison in `scripts/differential_fuzz.py`.

Small Python scripts stand in for the two builds and write reports that differ in a known way, so
the tests show what the tool calls a difference, what it lets pass, and what it refuses to judge.

Run with `python3 scripts/differential_fuzz_test.py`. No network, no build of the validator.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import importlib.util
import io
import pathlib
import re
import sys
import tempfile
import unittest
import zipfile
from unittest import mock

ROOT = pathlib.Path(__file__).resolve().parents[1]

_spec = importlib.util.spec_from_file_location(
    "differential_fuzz", ROOT / "scripts" / "differential_fuzz.py"
)
fuzz = importlib.util.module_from_spec(_spec)
sys.modules["differential_fuzz"] = fuzz  # Dataclasses look their module up there.
_spec.loader.exec_module(fuzz)

# A build that writes the same report for every feed, after a change to it.
STUB = """#!PYTHON
import json, os, pathlib, sys, time

def group(code, *samples, more=0):
    total = len(samples) + more
    return dict(code=code, severity="WARNING", totalNotices=total, sampleNotices=list(samples))

out = pathlib.Path(sys.argv[sys.argv.index("-o") + 1])
far = group("stop_too_far", {"row": 2, "distance": 0.1}, {"row": 3, "distance": 1.0})
points = group("single_shape_point", {"row": 5}, {"row": 9})
many = group("timeframe_overlap", {"row": 1}, {"row": 2}, more=5000)
summary = {
    "validatedAt": time.time(),
    "threads": os.environ["RAYON_NUM_THREADS"],
    "gtfsInput": sys.argv[sys.argv.index("-i") + 1],
    "counts": {"Stops": 2},
}
report = {"summary": summary, "notices": [many, points, far]}
errors = {"notices": []}
code = 0
CHANGE
(out / "report.json").write_text(json.dumps(report))
(out / "system_errors.json").write_text(json.dumps(errors))
(out / "report.html").write_text(str(time.time()))
sys.exit(code)
"""


class StubCase(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = pathlib.Path(folder.name)
        self.out = self.folder / "out"
        self.out.mkdir()

    def build(self, name: str, change: str) -> str:
        path = self.folder / name
        path.write_text(STUB.replace("PYTHON", sys.executable).replace("CHANGE", change))
        path.chmod(0o755)
        return str(path)

    def run_tool(self, *arguments: str) -> tuple[int, str]:
        """The exit code and everything that was printed."""
        printed = io.StringIO()
        with contextlib.redirect_stdout(printed), contextlib.redirect_stderr(printed):
            code = fuzz.main([*arguments, "--out", str(self.out), "--workers", "2"])
        return code, printed.getvalue()

    def compare(self, change: str, *more: str, base: str = "") -> tuple[int, str]:
        """Compares a build with one that has the change."""
        builds = "--base", self.build("base", base), "--new", self.build("new", change)
        return self.run_tool("feeds", *builds, "--count", "1", *more)

    def assert_equal(self, change: str, *more: str) -> None:
        code, printed = self.compare(change, *more)
        self.assertEqual(code, 0, printed)
        self.assertEqual(list(self.out.iterdir()), [], "the feed is only kept when builds differ")


class Differences(StubCase):
    def test_equal_reports(self) -> None:
        # The stub already varies the time, the number of threads and the HTML.
        self.assert_equal("")

    def test_every_change_is_found(self) -> None:
        for change, expected in {
            'far["totalNotices"] = 3': "stop_too_far: other totals",
            'far["sampleNotices"][1]["row"] = 4': "stop_too_far: other samples",
            'del far["sampleNotices"][1]["row"]': "row: base 3, new nothing",
            'far["sampleNotices"].reverse()': "stop_too_far: another order",
            'far["sampleNotices"][1] = {"distance": 1.0, "row": 3}': "the order of the fields",
            'far["severity"] = "ERROR"': "stop_too_far: only the new build reports it",
            'report["notices"].remove(far)': "stop_too_far: only the base build reports it",
            'report["notices"].reverse()': "notices: another order of the codes",
            'summary["counts"]["Stops"] = 3': "summary: differs",
            'errors["notices"].append(group("i_o_error", {}))': "i_o_error: only the new build",
            "code = 1": "exit code: differs",
        }.items():
            with self.subTest(change=change):
                code, printed = self.compare(change)
                self.assertEqual(code, 1, printed)
                self.assertIn(expected, printed)

    def test_floats_are_compared_as_they_are_spelled(self) -> None:
        for number in ("0.10000000000000002", "0.09999999999999999"):
            code, printed = self.compare(f'far["sampleNotices"][0]["distance"] = {number}')
            self.assertEqual(code, 1, printed)
            self.assertIn(f"distance: base 0.1, new {number}", printed)
        code, printed = self.compare('far["sampleNotices"][1]["distance"] = 1')
        self.assertEqual(code, 1, printed)
        self.assertIn("distance: base 1.0, new 1\n", printed)

    def test_codes_in_random_order_are_compared_as_sets(self) -> None:
        self.assert_equal('points["sampleNotices"].reverse()')
        code, printed = self.compare('points["sampleNotices"][0]["row"] = 6')
        self.assertEqual(code, 1, printed)
        self.assertIn("single_shape_point: other samples", printed)

    def test_a_cut_short_list_in_random_order_tells_nothing_but_the_total(self) -> None:
        self.assert_equal('many["sampleNotices"][0]["row"] = 77')
        code, printed = self.compare('many["totalNotices"] += 1')
        self.assertEqual(code, 1, printed)
        self.assertIn("timeframe_overlap: other totals", printed)

    def test_a_crash_or_time_out_of_either_build_counts(self) -> None:
        killed = "os.kill(os.getpid(), 9)"
        for change, expected in {
            killed: "build: crashed with exit code -9",
            "sys.exit(101)": "build: crashed with exit code 101",
            "time.sleep(60)": "build: timed out",
        }.items():
            with self.subTest(change=change):
                code, printed = self.compare(change, "--timeout", "4")
                self.assertEqual(code, 1, printed)
                self.assertIn(f"new {expected}", printed)
        code, printed = self.compare(killed, base=killed)
        self.assertEqual(code, 1, printed)
        self.assertIn("base build: crashed", printed)

    def test_a_missing_or_broken_report_counts(self) -> None:
        code, printed = self.compare("sys.exit(0)")
        self.assertEqual(code, 1, printed)
        self.assertIn("files: not the same ones", printed)
        code, printed = self.compare('(out / "z.json").write_text("{")')
        self.assertEqual(code, 1, printed)
        self.assertIn("z.json is not JSON", printed)


class Allowed(StubCase):
    def test_an_allowed_code_may_have_other_samples_and_totals(self) -> None:
        change = 'far["totalNotices"] = 3; far["sampleNotices"].pop()'
        self.assert_equal(change, "--allow", "stop_too_far")
        self.assert_equal('report["notices"].remove(far)', "--allow", "stop_too_far")

    def test_the_other_codes_are_still_compared(self) -> None:
        change = 'far["totalNotices"] = 3; points["totalNotices"] = 3'
        code, printed = self.compare(change, "--allow", "stop_too_far")
        self.assertEqual(code, 1, printed)
        self.assertIn("single_shape_point: other totals", printed)
        self.assertNotIn("stop_too_far: ", printed)

    def test_the_summary_can_be_allowed(self) -> None:
        self.assert_equal('summary["counts"]["Stops"] = 3', "--allow", "summary")

    def test_codes_declared_in_a_text(self) -> None:
        text = "Faster shapes.\n\nReport-changes: stop_too_far\n"
        with mock.patch.dict("os.environ", {"TEXT": text}):
            self.assert_equal('far["totalNotices"] = 3', "--allow-declared", "TEXT")
        code, printed = self.compare('far["totalNotices"] = 3', "--allow-declared", "NO_SUCH_TEXT")
        self.assertEqual(code, 1, printed)

    def test_reordering_preserves_samples_and_totals(self) -> None:
        with mock.patch.dict("os.environ", {"TEXT": "Report-order-changes: stop_too_far"}):
            flags = "--allow-declared", "TEXT"
            self.assert_equal('far["sampleNotices"].reverse()', *flags)
            for change in ('far["totalNotices"] += 1', 'far["sampleNotices"][0]["row"] += 1'):
                code, printed = self.compare(change, *flags)
                self.assertEqual(code, 1, printed)

    def test_resolved_panic_cannot_mask_a_new_panic(self) -> None:
        panic = dict(code="runtime_exception_in_validator_error", severity="ERROR",
                     totalNotices=1, sampleNotices=[dict(exception="panic", validator="shapes")])
        resolved = frozenset({"shapes"})
        self.assertFalse(fuzz.compare_notices([panic], [], set(), resolved=resolved))
        self.assertTrue(fuzz.compare_notices([panic], [panic], set(), resolved=resolved))
        self.assertTrue(fuzz.compare_notices([], [panic], set(), resolved=resolved))
        self.assertTrue(fuzz.compare_notices([panic], [], set(), resolved=frozenset({"trips"})))

    def test_loader_reference_must_reproduce_the_difference(self) -> None:
        change = 'summary["counts"]["Stops"] = 3'
        flags = "--loader-reference", self.build("loader", change)
        with mock.patch.object(fuzz, "has_ambiguous_input", return_value=True):
            self.assert_equal(change, *flags)
            code, printed = self.compare('summary["counts"]["Stops"] = 4', *flags)
            self.assertEqual(code, 1, printed)
            self.assertTrue(list(self.out.glob("*/loader/report.json")))
        with mock.patch.object(fuzz, "has_ambiguous_input", return_value=False):
            code, printed = self.compare(change, *flags)
            self.assertEqual(code, 1, printed)

    def test_only_codes_are_taken_from_a_text(self) -> None:
        for text, expected in {
            "": set(),
            "No Report-changes: stop_too_far here": set(),
            "report-changes: a_1, b\r\nmore\r\nReport-changes: `c`": {"a_1", "b", "c"},
            "Report-changes: a, $(touch x), ../b, c d, --out, D, \u0435": {"a"},
            "Report-changes:\nstop_too_far": set(),
        }.items():
            with self.subTest(text=text):
                printed = io.StringIO()
                with contextlib.redirect_stdout(printed):
                    self.assertEqual(fuzz.declared_codes(text), expected)
                self.assertNotIn("touch", printed.getvalue())


class Outcomes(StubCase):
    def test_a_feed_that_differs_is_kept_with_both_reports(self) -> None:
        self.compare('far["totalNotices"] = 3')
        (folder,) = self.out.iterdir()
        kept = {str(path.relative_to(folder)) for path in folder.rglob("*") if path.is_file()}
        reports = {"base/report.json", "base/system_errors.json"}
        reports |= {"new/report.json", "new/system_errors.json"}
        self.assertEqual(kept, {"feed.zip", "difference.txt", *reports})
        text = (folder / "difference.txt").read_text(encoding="utf-8")
        self.assertIn("stop_too_far: other totals", text)
        self.assertIn(f"{self.folder / 'new'} -i {folder / 'feed.zip'}", text)

    def test_only_a_few_feeds_are_kept_for_one_code(self) -> None:
        code, printed = self.compare('far["totalNotices"] = 3', "--count", "9")
        self.assertEqual(code, 1, printed)
        self.assertIn("9 runs", printed)
        self.assertIn("other totals (9)", printed)
        self.assertEqual(len(list(self.out.iterdir())), fuzz.KEEP)

    def test_flags_take_turns(self) -> None:
        change = 'far["totalNotices"] = 3 if "--thorough" in sys.argv else 2'
        flags = "--flags=--google_rules", "--flags=--google_rules --thorough"
        code, printed = self.compare(change, "--count", "4", *flags)
        self.assertEqual(code, 1, printed)
        self.assertIn("4 runs", printed)
        self.assertIn("other totals (2)", printed)

    def test_given_feeds_run_with_every_set_of_flags(self) -> None:
        feeds = self.folder / "feeds"
        (feeds / "loose").mkdir(parents=True)
        (feeds / "loose" / "stops.txt").write_text("stop_id\n")
        with zipfile.ZipFile(feeds / "packed.zip", "w") as archive:
            archive.writestr("stops.txt", "stop_id\n")
        (feeds / "README.md").write_text("no feed")
        builds = "--base", self.build("base", ""), "--new", self.build("new", "")
        code, printed = self.run_tool("compare", *builds, str(feeds))
        self.assertEqual(code, 0, printed)
        self.assertIn(f"{2 * len(fuzz.DEFAULT_FLAGS)} runs", printed)
        code, printed = self.run_tool("archives", *builds, "--count", "3", str(feeds))
        self.assertEqual(code, 0, printed)

    def test_a_comparison_that_was_not_made_is_no_success(self) -> None:
        builds = "--base", self.build("base", ""), "--new"
        new = self.build("new", "")
        for arguments in (
            ("feeds", *builds, str(self.folder / "missing"), "--count", "1"),
            ("feeds", *builds, new, "--seconds", "0"),
            ("compare", *builds, new, str(self.out)),
            ("archives", *builds, new, "--count", "1", new),  # The stub is no archive.
        ):
            with self.subTest(arguments=arguments):
                code, printed = self.run_tool(*arguments)
                self.assertEqual(code, 2, printed)
        code, printed = self.compare("sys.exit(1)", base="sys.exit(1)")
        self.assertEqual(code, 2, printed)
        self.assertIn("no report was written", printed)


class RandomFeeds(unittest.TestCase):
    def test_the_generator_knows_every_file_and_column(self) -> None:
        source = (ROOT / "crates/gtfs_validator_core/src/csv_schema.rs").read_text(encoding="utf-8")
        lists = re.findall(r"const (\w+)_FIELDS: &\[&str\] =\s+&\[(.*?)\];", source, re.DOTALL)
        schema = {
            f"{name.lower()}.txt": set(re.findall(r'"(\w+)"', columns))
            for name, columns in lists
            if not name.endswith(("_REQUIRED", "_RECOMMENDED"))
        }
        self.assertEqual(set(schema), set(fuzz.COLUMNS))
        for file, columns in schema.items():
            with self.subTest(file=file):
                known = {name.rstrip("*") for name in fuzz.COLUMNS[file] if not name.endswith("?")}
                self.assertEqual(known, columns)

    def test_every_file_is_generated(self) -> None:
        seen = set()
        for number in range(200):
            seen.update(fuzz.Feed(f"every-{number}").files())
        self.assertLessEqual({*fuzz.COLUMNS, "locations.geojson"}, seen)

    def test_a_feed_is_handed_over_as_an_archive_or_as_a_folder(self) -> None:
        forms = set()
        with tempfile.TemporaryDirectory() as folder:
            for number in range(40):
                place = pathlib.Path(folder, str(number))
                place.mkdir()
                feed = fuzz.make_feed(argparse.Namespace(command="feeds"), place.name, place)
                forms.add(feed.name)
                paths = [path for path in feed.rglob("*") if path.is_file()]
                files = {str(path.relative_to(feed)): path.read_bytes() for path in paths}
                files = files or fuzz.read_feed(feed)
                self.assertEqual(files, fuzz.Feed(place.name).files())
        self.assertEqual(forms, {"feed", "feed.zip"})

    def test_a_name_stands_for_the_same_feed_everywhere(self) -> None:
        # The digest changes with the generator, and then has to be renewed here. It must not
        # change with the machine or the version of Python.
        digest = hashlib.sha256()
        for number in range(60):
            for file, data in fuzz.Feed(f"digest-{number}").files().items():
                digest.update(file.encode() + b"\0" + data + b"\0")
        expected = "f33da09ffadceac36dc309ecd6a6941536232bbe5abd1c270d4983c677183d44"
        self.assertEqual(digest.hexdigest(), expected)


class DamagedArchives(unittest.TestCase):
    def test_the_archive_is_sound_but_for_the_damage(self) -> None:
        files = fuzz.Feed("archive").files()
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder, "feed.zip")
            for number in range(50):
                with mock.patch.object(fuzz, "DAMAGES", ["none"]):
                    fuzz.write_damaged_archive(fuzz.Dice(f"sound-{number}"), files, path)
                self.assertEqual(fuzz.read_feed(path), files)

    def test_each_damage_changes_the_archive(self) -> None:
        files = {"stops.txt": b"stop_id,stop_name\n" + b"S1,Main Street\n" * 40}
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder, "feed.zip")
            for damage in fuzz.DAMAGES:
                archives = set()
                for damages in (["none"], [damage]):
                    with mock.patch.object(fuzz, "DAMAGES", damages):
                        fuzz.write_damaged_archive(fuzz.Dice("harm"), files, path)
                    archives.add(path.read_bytes())
                with self.subTest(damage=damage):
                    self.assertEqual(len(archives), 1 if damage == "none" else 2)


if __name__ == "__main__":
    unittest.main(verbosity=2)

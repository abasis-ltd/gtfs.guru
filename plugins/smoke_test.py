"""Exercise the actual packaged skill, including ZIP extraction without mode bits."""

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from zipfile import ZipFile


ROOT = Path(__file__).resolve().parents[1]


def verify(package):
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        with ZipFile(package) as plugin:
            plugin.extractall(work / "plugin")
        script = work / "plugin" / "skills" / "gtfs" / "scripts" / "validate.py"
        attachment = work / "Тест GTFS.zip"
        fixtures = ROOT / "test-gtfs-feeds"
        for fixture, missing_file in [
            ("base-valid.zip", False),
            ("errors/core-files/missing_required_file.zip", True),
        ]:
            shutil.copyfile(fixtures / fixture, attachment)
            flags = ["--thorough"] if missing_file else []
            result = subprocess.check_output([sys.executable, script, *flags, "--", attachment])
            report = json.loads(result)
            assert report["source"] == attachment.name
            validation = report["validation"]
            assert (validation["errors"] > 0) == missing_file
            codes = {group["code"] for group in validation["issueGroups"]}
            assert ("missing_required_file" in codes) == missing_file
            if missing_file:
                assert any(ex["code"] == "missing_required_file" for ex in report["noticeExamples"])
        attachment.write_bytes(b"not a zip")
        corrupt = subprocess.run([sys.executable, script, attachment], capture_output=True)
        assert corrupt.returncode != 0 and not corrupt.stdout
        attachment.unlink()
        missing = subprocess.run([sys.executable, script, attachment], capture_output=True)
        assert missing.returncode != 0 and not missing.stdout
        print(f"Passed {package.name}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("packages", nargs="+", type=Path)
    for plugin_zip in parser.parse_args().packages:
        verify(plugin_zip)

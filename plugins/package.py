"""Build the ChatGPT and Claude plugins using verified gtfs.guru release assets."""

import argparse
import hashlib
import io
import json
from pathlib import Path
import tarfile
import urllib.request
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


ROOT = Path(__file__).resolve().parent
RELEASE = "v1.1.2"
ASSETS = {
    "x86_64": ("linux-x86_64-musl", "aa25c134f3808e5dd38bd126627935b337d00dd0411166ad588897836b37cea6"),
    "aarch64": ("linux-aarch64", "95b9cae9b67d8f21db106069297da61846feec11aa8f1e3c17c16220b2ee26bf"),
}


def read_server(platform, digest, assets_dir):
    name = f"gtfs-guru-mcp-{platform}.tar.gz"
    if assets_dir:
        archive = (assets_dir / name).read_bytes()
    else:
        url = f"https://github.com/abasis-ltd/gtfs.guru/releases/download/{RELEASE}/{name}"
        with urllib.request.urlopen(url, timeout=90) as response:
            archive = response.read()
    if hashlib.sha256(archive).hexdigest() != digest:
        raise ValueError(f"SHA-256 mismatch for {name}")
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as tar:
        return tar.extractfile("gtfs-guru-mcp").read()


def add_file(bundle, name, data, mode=0o644):
    entry = ZipInfo(name)
    entry.create_system = 3
    entry.external_attr = (0o100000 | mode) << 16
    bundle.writestr(entry, data, compress_type=ZIP_DEFLATED)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=ROOT.parent / "output" / "chat-plugins")
    parser.add_argument("--assets-dir", type=Path, help="directory of cached release archives")
    args = parser.parse_args()
    binaries = {arch: read_server(*asset, args.assets_dir) for arch, asset in ASSETS.items()}
    args.out.mkdir(parents=True, exist_ok=True)
    for client, manifest in [("chatgpt", "plugin.json"), ("claude", ".claude-plugin/plugin.json")]:
        path = args.out / f"gtfs-guru-{client}.zip"
        with ZipFile(path, "w") as bundle:
            metadata = json.loads((ROOT / "plugin.json").read_text())
            if client == "chatgpt":
                metadata["$schema"] = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json"
            add_file(bundle, manifest, json.dumps(metadata, indent=2).encode())
            add_file(bundle, "README.md", (ROOT / "README.md").read_bytes())
            add_file(bundle, "assets/icon.png", (ROOT.parent / "gtfs-guru-mark.png").read_bytes())
            add_file(bundle, "LICENSE", (ROOT.parent / "LICENSE").read_bytes())
            for name in ["skills/gtfs/SKILL.md", "skills/gtfs/scripts/validate.py"]:
                add_file(bundle, name, (ROOT / name).read_bytes())
            for arch, binary in binaries.items():
                add_file(bundle, f"skills/gtfs/bin/linux-{arch}/gtfs-guru-mcp", binary, 0o755)
        print(path)


if __name__ == "__main__":
    main()

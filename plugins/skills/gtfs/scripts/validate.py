"""Call validate_gtfs for one chat attachment over MCP stdio."""

import argparse
import asyncio
import json
import os
from pathlib import Path
import platform
import shutil
import sys
import tempfile
from zipfile import is_zipfile


def find_server(work):
    arch = platform.machine().lower()
    bundled = Path(__file__).resolve().parents[1] / "bin" / f"linux-{arch}" / "gtfs-guru-mcp"
    if sys.platform == "linux" and bundled.is_file():
        if os.access(bundled, os.X_OK):
            return bundled
        # Some ZIP importers discard Unix permission bits.
        staged = work / "gtfs-guru-mcp"
        shutil.copyfile(bundled, staged)
        staged.chmod(0o700)
        return staged
    installed = shutil.which("gtfs-guru-mcp")
    if installed:
        return installed
    raise RuntimeError(f"No gtfs-guru-mcp for {sys.platform}/{arch}. Install it on PATH.")


async def send(process, method, params, request_id=None):
    message = {"jsonrpc": "2.0", "method": method, "params": params}
    if request_id is not None:
        message["id"] = request_id
    process.stdin.write((json.dumps(message) + "\n").encode())
    await process.stdin.drain()
    if request_id is None:
        return
    while line := await process.stdout.readline():
        response = json.loads(line)
        if response.get("id") != request_id:
            continue
        if "error" in response:
            raise RuntimeError(response["error"]["message"])
        return response["result"]
    raise RuntimeError("The MCP server closed its output before returning a result.")


async def validate(server, source, thorough):
    process = await asyncio.create_subprocess_exec(
        server, "--allow-dir", source.parent, stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE, limit=64 * 1024 * 1024,
    )
    try:
        await send(process, "initialize", {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "gtfs-chat", "version": "0.1.0"},
        }, 1)
        await send(process, "notifications/initialized", {})
        result = await send(process, "tools/call", {
            "name": "validate_gtfs", "arguments": {"source": str(source), "thorough": thorough},
        }, 2)
        if result.get("isError"):
            raise RuntimeError(" ".join(item.get("text", "") for item in result["content"]))
        return result["structuredContent"]
    finally:
        if process.returncode is None:
            process.kill()
        await process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("zip", type=Path)
    parser.add_argument("--thorough", action="store_true", help="enable additional GTFS checks")
    args = parser.parse_args()
    attachment = args.zip
    if not attachment.is_file() or not is_zipfile(attachment):
        parser.error("Select an existing GTFS ZIP attachment.")
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        source = work / "feed" / "attachment.zip"
        source.parent.mkdir()
        try:
            os.link(attachment.resolve(), source)
        except OSError:
            shutil.copyfile(attachment, source)
        call = validate(find_server(work), source, args.thorough)
        report = asyncio.run(asyncio.wait_for(call, timeout=600))
        report["source"] = attachment.name
        print(json.dumps(report, ensure_ascii=False))


if __name__ == "__main__":
    try:
        main()
    except asyncio.TimeoutError:
        sys.exit("GTFS validation timed out after 10 minutes.")
    except (OSError, RuntimeError, ValueError, KeyError) as error:
        sys.exit(f"GTFS validation failed: {error}")

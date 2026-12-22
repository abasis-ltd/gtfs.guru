<div align="center">

<img src="gtfs-guru-mark.png" alt="GTFS Guru" width="120">

# GTFS Guru

**A fast, native, multi-platform GTFS validator.**

[![CI](https://github.com/abasis-ltd/gtfs.guru/actions/workflows/rust.yml/badge.svg)](https://github.com/abasis-ltd/gtfs.guru/actions)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Crates.io](https://img.shields.io/crates/v/gtfs-guru.svg)](https://crates.io/crates/gtfs-guru)
[![PyPI](https://img.shields.io/pypi/v/gtfs-guru.svg)](https://pypi.org/project/gtfs-guru/)

[Try it in your browser](https://gtfs.guru) · [Documentation](https://abasis-ltd.github.io/gtfs.guru/) · [Download](https://github.com/abasis-ltd/gtfs.guru/releases/latest)

</div>

---

GTFS Guru checks your transit data for errors before it goes live on Google
Maps, Apple Maps, or any other journey planner — 110 validators over your
schedules, routes, stops, fares, and shapes, in seconds, on your own machine.

> [!NOTE]
> Inspired by [MobilityData/gtfs-validator](https://github.com/MobilityData/gtfs-validator).
> We rebuilt the validation logic from the ground up in Rust for speed, privacy,
> and portability. The report shape and notice codes are closely compatible; the
> rule sets are not identical.

## Table of contents

- ⭐ [Why GTFS Guru](#why-gtfs-guru)
- ⚙️ [Installation](#installation)
- 📝 [Usage](#usage)
  - ⌨️ [Command line](#command-line)
  - 🐍 [Python](#python)
  - 🖥️ [Desktop app](#desktop-app)
  - 🌐 [Browser](#browser)
  - 🤖 [MCP server](#mcp-server)
  - 🔁 [Continuous integration](#continuous-integration)
- ⚡ [Performance](#performance)
- 🧩 [How the pieces fit](#how-the-pieces-fit)
- 📕 [Documentation](#documentation)
- 🔎 [Contributing](#contributing)
- 📜 [License](#license)

## Why GTFS Guru?

- **Fast native engine** — parallel CSV loading keeps even 16-million-row feeds in the seconds range, with no JVM startup cost.
- **Private by default** — runs locally. Pre-release schedules never leave your machine.
- **Everywhere you work** — desktop app, CLI, Python library, Web API, WebAssembly, and an MCP server for LLM clients.
- **Built for CI** — SARIF, JSON, and HTML reports, status badges, exit codes, and a ready-made GitHub Action.
- **Deep coverage** — 110 validators, optional Google-specific rules, and a `--thorough` mode.
- **Fixes, not just complaints** — `--fix` writes a repaired copy of the feed and validates it again.

| | Java Validator | GTFS Guru |
| :--- | :--- | :--- |
| **Speed** | JVM startup + Java pipeline | Native binary, [7.0–8.7× faster](docs/benchmarks.md) |
| **Memory, small feed** | 270 MB | 18 MB |
| **Platform** | Java runtime required | Standalone binary |
| **Python** | Wrapper only | Native (`pip install`) |
| **Browser** | Server-side only | Browser-native (WASM) |
| **CI output** | — | SARIF + JSON/HTML + badges |

## Installation

**Desktop app** — download the installer for macOS, Windows, or Linux from the
[releases page](https://github.com/abasis-ltd/gtfs.guru/releases/latest), then
drag your `gtfs.zip` onto the window. No command line involved.

**Command line** — macOS and Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/abasis-ltd/gtfs.guru/main/scripts/install.sh | bash
```

Windows PowerShell:

```powershell
iwr -useb https://raw.githubusercontent.com/abasis-ltd/gtfs.guru/main/scripts/install.ps1 | iex
```

**Python** — for notebooks and ETL pipelines (Python 3.8+):

```bash
pip install gtfs-guru
```

Also available with `cargo install gtfs-guru`. Every platform archive, the
installer's environment variables, and building from source are in the
[installation guide](docs/installation.md).

## Usage

Every surface below runs the same Rust engine and emits the same notice codes,
so a feed that passes in CI passes in the desktop app.

### Command line

```bash
# Validate a feed; writes report.json, report.html, and system_errors.json
gtfs-guru -i gtfs.zip -o ./report

# Validate a GTFS-Realtime snapshot together with its schedule
gtfs-guru rt --rt tripupdates.pb -i gtfs.zip -o ./report

# Compare consecutive captures of the same realtime feed in capture order
gtfs-guru rt --previous-rt previous.pb --rt current.pb --no-static -o ./report

# Validate straight from a URL
gtfs-guru -u https://example.com/gtfs.zip -o ./report

# Fail a CI job on any error, and hand SARIF to your code scanner
gtfs-guru -i gtfs.zip -o ./report --fail-on error --sarif gtfs.sarif.json

# See what a repair would change, then write a fixed copy
gtfs-guru -i gtfs.zip -o ./report --fix-dry-run
gtfs-guru -i gtfs.zip -o ./report --fix

# Compare a feed update and fail on new errors
gtfs-guru diff old.zip new.zip --fail-on-new-errors
```

Full option list, subcommands, badges, and CI recipes: [**usage guide**](docs/usage.md).

### Python

A native extension rather than a subprocess wrapper, for notebooks and ETL
pipelines:

```python
import gtfs_guru

report = gtfs_guru.validate("gtfs.zip")
print(f"Valid: {report.is_valid}, notices: {len(report.notices)}")
report.save_html("validation_report.html")

for notice in report.notices:
    if notice.severity == "ERROR":
        print(notice.code, notice.message)
```

Every attribute of the report object: [**Python API**](docs/python_api.md).

### Desktop app

Drag a `gtfs.zip` onto the window and read the result — no command line, no
upload. Errors that carry coordinates are plotted, so a stop placed far from
its shape is visible rather than merely counted.

![The desktop app after validating a feed: error, warning, and info counts, buttons for the HTML and JSON reports, and a map plotting a stop against the closest point on its shape](images/desktop-scan-complete.jpeg)

Installers for macOS, Windows, and Linux are on the
[releases page](https://github.com/abasis-ltd/gtfs.guru/releases/latest).

### Browser

[gtfs.guru](https://gtfs.guru) runs the validator as WebAssembly inside the
tab. The feed is never uploaded — nothing to send, nothing to store — and the
same page also compares two feeds against each other.

![The browser validator showing a completed scan with error and warning counts, and a preview of the notices an MCP client would receive](images/web-scan-complete.jpeg)

How the WASM build works, and how to embed it: [**browser guide**](docs/wasm.md).

### MCP server

`gtfs-guru-mcp` lets an LLM client validate feeds itself and answer questions
about the result, with concrete rows and IDs rather than only counts.

![An AI agent asked to validate a feed, answering with the error and warning tables the MCP server returned](images/mcp-explained.jpeg)

Install it with `cargo install gtfs-guru-mcp` (or take the archive from the
[releases page](https://github.com/abasis-ltd/gtfs.guru/releases/latest)), then
point your client at the directory holding your feeds:

```json
{
  "mcpServers": {
    "gtfs-guru": {
      "command": "gtfs-guru-mcp",
      "args": ["--allow-dir", "/path/to/feeds"]
    }
  }
}
```

The tool list, the HTTP mode, and the token setup: [**LLM guide**](docs/llm.md).

Attach a GTFS Schedule ZIP and send `/gtfs` in a chat with the plugin enabled.
See [ChatGPT and Claude plugins](plugins/README.md) for packages and setup.

### Continuous integration

Validate on every push with the bundled GitHub Action:

```yaml
- uses: actions/checkout@v4
- uses: abasis-ltd/gtfs.guru/action@v1
  with:
    feed: feed.zip
    fail-on: error
```

It fails the job on errors, writes JSON and HTML reports into the output
directory, pushes SARIF to GitHub code scanning, and can emit a status badge
for your README.

## Performance

Version 1.3.0 on an Apple M5 Max, warm page cache, 8 threads, each tool writing
its normal report files:

| Feed | `stop_times.txt` rows | `gtfs.guru` | canonical `gtfs-validator` 9.0.1 |
| :--- | ---: | ---: | ---: |
| SBB Switzerland | 13.0M | **2.28 s** | 19.78 s |
| OVapi NL | 15.6M | **3.01 s** | 21.00 s |

Both tools use 3 to 4 GB of memory on feeds of this size.

On the small feeds in `test-gtfs-feeds/` (326 cases, median 1.6 KB), where JVM
startup is most of the run rather than the validation work, the gap widens to a
median of **51x** (22-81x), and `gtfs.guru` needs a median of 18 MB of memory
against 270 MB.

Setup, caveats, and commands to reproduce: [**benchmarks**](docs/benchmarks.md).

## How the pieces fit

One validation engine, one report layer, and a thin adapter per surface. The
adapters share the rule set and the notice codes; none of them reimplements
validation.

```mermaid
flowchart TD
    subgraph engine["Shared engine"]
        direction LR
        model["gtfs-guru-model<br/><i>feed types, string pool</i>"]
        core["gtfs-guru-core<br/><i>loading + 110 validators</i>"]
        profile["gtfs-guru-profile<br/><i>feed statistics</i>"]
        report["gtfs-guru-report<br/><i>JSON · HTML · SARIF</i>"]
        model --> core
        core --> profile
        core --> report
        model --> profile
        model --> report
    end

    engine --> cli["gtfs-guru<br/><i>CLI · GitHub Action</i>"]
    engine --> gui["gtfs-guru-gui<br/><i>desktop app · Tauri</i>"]
    engine --> wasm["gtfs-guru-wasm<br/><i>browser · WebAssembly</i>"]
    engine --> web["gtfs-guru-web<br/><i>HTTP service</i>"]
    engine --> python["gtfs-guru-python<br/><i>pip install · PyO3</i>"]
    engine --> mcp["gtfs-guru-mcp<br/><i>MCP server for LLM clients</i>"]
```

Each surface links only the engine crates it needs, not all four — the exact
per-crate dependencies, and the directory each crate lives in, are in
[CONTRIBUTING.md](CONTRIBUTING.md#project-layout).

Rust throughout, with Tauri for the desktop shell, `wasm-bindgen` (and rayon
where the browser allows threads) for the WebAssembly build, and PyO3 for the
Python extension.

## Documentation

| Guide | What's in it |
| --- | --- |
| [Installation](docs/installation.md) | Every platform, installer flags, building from source |
| [Usage](docs/usage.md) | CLI options, `diff` / `profile` / `explain`, exit codes, badges, CI |
| [Benchmarks](docs/benchmarks.md) | Method, numbers, and how to reproduce them |
| [LLM Guide](docs/llm.md) | Compact copy/paste reference and the MCP server |
| [Python API](docs/python_api.md) | The `gtfs_guru` module |
| [Validation Rules](docs/rules.md) | Every notice code the 110 validators emit |
| [Browser (WASM)](docs/wasm.md) | Running the validator client-side |

## Contributing

Contributions are very welcome — new rules, bug fixes, documentation.

```bash
git clone https://github.com/abasis-ltd/gtfs.guru
cd gtfs.guru
cargo test --workspace
```

The checkout selects Rust 1.100.1 when you use [rustup](https://rustup.rs). On Linux, also install the
[system dependencies](docs/system-dependencies.md). See
[CONTRIBUTING.md](CONTRIBUTING.md) for the project layout, the review workflow,
and the style guide, and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) for community
expectations.

Found a security issue? Please follow [SECURITY.md](SECURITY.md) rather than
opening a public issue.

## License

[Apache-2.0](LICENSE). Free to use for everyone.

# Repository Guidelines

## Overview

- A Rust implementation of the canonical Java `MobilityData/gtfs-validator`.
- Workspace crates live in `crates/`; core logic is in `gtfs_validator_core`, deterministic feed facts live in `gtfs_validator_profile`, and CLI, MCP, web, WASM, Python, and GUI are adapters.
- Benchmark inputs and the Java baseline live in `benchmark-feeds/` (`gtfs-validator.jar`).

## System Dependencies (Linux)

See `docs/system-dependencies.md` for the package list.

## Essential Commands

- `cargo build` (all crates except the Tauri desktop one, which `default-members`
  excludes; it costs ~4 GB of debug artifacts and the webkit2gtk tree)
- `cargo build -p gtfs-guru-gui` (desktop crate, when you are working on it)
- `cargo build --release -p gtfs-guru` (CLI binary)
- `cargo run --release -p gtfs-guru-web` (local API server)
- `cargo test` or `cargo test -p gtfs-guru-core`
- `cargo fmt` and `cargo clippy --all-targets --all-features -- -D warnings`
- Golden suite: build the release CLI first and hand it to the runner, so it
  does not fall back to `cargo run` and build the 13-16 GB debug tree:
  ```
  cargo build --release -p gtfs-guru
  GTFS_VALIDATOR_BIN=./target/release/gtfs-guru scripts/ci_golden.sh
  ```
  Omitting it on a near-full disk fails the build and the suite reports
  `validator failed for <case>`, which looks like a validator bug instead.
  See `docs/golden.md`.
- Spec watcher (upstream spec and canonical validator drift):
  ```
  python3 scripts/spec_watch_test.py                      # offline, no cargo
  GTFS_VALIDATOR_BIN=./target/release/gtfs-guru \
    python3 scripts/spec_watch.py check                   # needs network
  ```
  The accepted upstream state lives in
  `crates/gtfs_validator_core/spec_baseline.json` and is compiled into reports as
  `summary.specRevision` / `summary.canonicalBaseline`. Never edit it by hand;
  regenerate it with `scripts/spec_watch.py update-baseline` and follow the
  protocol in `docs/spec-watch.md`.
- Real-world parity: twelve pinned MobilityData datasets covering flexible
  services, Fares v2 and pathways, checked against the committed baseline and
  (before releases) against the canonical Java validator. The feed `.zip` files
  are never committed.
  ```
  python3 scripts/real_world_corpus.py fetch
  GTFS_VALIDATOR_BIN=./target/release/gtfs-guru MODE=self scripts/ci_real_world.sh
  ```
  See `docs/real-world-parity.md`.
- Differential fuzzing: a change of the engine that is not meant to change
  reports is compared with the commit it started from, on thousands of small
  random feeds. Build the CLI of both commits, then:
  ```
  python3 scripts/differential_fuzz_test.py               # offline, no cargo
  python3 scripts/differential_fuzz.py feeds --seconds 120 \
    --base target/gtfs-guru-base --new target/release/gtfs-guru
  ```
  Declare an intended change in the pull request text with a line
  `Report-changes: code_a, code_b`. See `docs/differential-fuzzing.md`.

## Detailed Guides

- Core validator and rules: `docs/agents/core-validator.md`
- CLI usage and outputs: `docs/agents/cli.md`
- Web API service: `docs/agents/web-api.md`
- Feed profiles, explanations, and MCP: `docs/agents/profile-mcp.md`
- WASM builds: `docs/agents/wasm.md`
- Python bindings: `docs/agents/python.md`
- Desktop GUI (Tauri): `docs/agents/gui.md`
- Benchmarks and profiling: `docs/agents/benchmarks.md`
- Generated artifacts and history cleanup: `docs/history-rewrite.md`
- Upstream spec/validator watcher and the baseline protocol: `docs/spec-watch.md`

## Contribution Basics

- Branch off `main`; do not push directly.
- Commit messages: imperative, present tense, <=72 chars.
- Run `cargo check` and `cargo test --all` before PRs; keep CI green.

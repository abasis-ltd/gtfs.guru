# Rust 1.100.0 upgrade validation

Measured on 2026-11-13. The validation date was fixed at 2026-11-12.

Rust 1.100.0 passes the project checks. This run shows essentially unchanged
overall CLI performance: the sum of the seven per-feed median wall times is
27.158 s on 1.97.1 and 27.149 s on 1.100.0 (0.03% lower). This aggregate is
a description of these seven snapshots, not a statistically established speedup.

## Method

- Apple M5 Max, 48 GiB RAM, macOS arm64; native release binaries.
- Same source tree: base commit `42d7a969ec5290474c8cfc6fa2ae8e1db569b54d` plus the three Clippy compatibility refactors in this change.
- Source diff SHA-256: `50505457db045dbbb73de29d57900b6c1e21e7f62bb0794413c420deb7a4f504`.
- Unchanged `Cargo.lock`, SHA-256: `38fd49b6f9f6bf8095bd2a86b081b72d03397f55e7a02903d7d24d45b404e39c`.
- Both binaries built with `cargo build --locked --release -p gtfs-guru`, using Rust 1.97.1 and 1.100.0 respectively.
- Eight Rayon threads, one untimed warm-up per binary and feed, then five measured runs per binary. Run order alternates each round.
- End-to-end wall time includes reading the ZIP, validation and writing normal reports. Update checks are disabled. No project builds or tests ran during measurement.
- Peak RSS is measured per child process with `wait4`; the table gives its median, in MiB.
- Notice fingerprints, feature lists and parse status match across every invocation. Full final JSON reports also match after removing runtime fields, sorting notice/summary arrays and rounding floats to 12 decimal places. HTML is not compared.

## Results

Positive time changes mean slower on 1.100.0. The ranges are min to max of the five measured runs.

| Feed | 1.97.1 median, s | 1.100.0 median, s | Time change | 1.97.1 range, s | 1.100.0 range, s | RSS 1.97.1, MiB | RSS 1.100.0, MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| alexandria | 0.026 | 0.027 | +3.85% | 0.026–0.027 | 0.027–0.031 | 18.5 | 18.7 |
| nysubway | 0.189 | 0.188 | -0.53% | 0.181–0.191 | 0.184–0.189 | 389.5 | 389.0 |
| paris | 0.285 | 0.285 | +0.00% | 0.282–0.288 | 0.284–0.287 | 385.8 | 383.1 |
| ch | 5.614 | 5.637 | +0.41% | 5.564–5.847 | 5.547–5.989 | 5464.5 | 5543.4 |
| de | 12.501 | 12.493 | -0.06% | 11.976–13.111 | 12.165–13.371 | 12456.4 | 12396.6 |
| il | 3.150 | 2.971 | -5.68% | 2.840–3.284 | 2.837–3.389 | 4173.8 | 4221.4 |
| nl | 5.393 | 5.548 | +2.87% | 5.345–5.927 | 5.417–5.807 | 6290.9 | 6321.6 |

There is no consistent speedup. IL has a lower median and NL a higher one,
but their run ranges overlap; five runs on a developer laptop do not establish
a durable gain or regression. Alexandria differs by only 1 ms. Median peak RSS
on the large feeds changes by less than 1.5%.

## Checks

- `cargo check --locked`: passed.
- `cargo test --all --locked`: 536 tests passed, zero failures or ignored tests.
- `cargo test --workspace --all-features --locked`: 536 tests passed, zero failures or ignored tests, after the Clippy refactors.
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`: passed.
- `cargo fmt --all -- --check`: passed.
- `cargo check --locked -p gtfs-guru-wasm --target wasm32-unknown-unknown`: passed.
- Offline spec watcher: 19 tests passed.
- Generated-page freshness and repository-artifact checks: passed.
- CI golden suite: passed (the committed manifest currently contains one case).
- All 12 pinned real-world feeds: parity gate 100/100; no notice, feature or parse regressions.
- Linux arm64 Docker production image: built; `/healthz` returned `ok`, `/version` returned `1.0.0`.

Cargo 1.100 also reports existing manifest warnings for unused dependencies and
redundant homepage fields. These do not fail the Clippy command above; dependency
cleanup is outside this toolchain change.

## Toolchain alignment and Docker bootstrap

`rust-toolchain.toml` pins local builds to 1.100.0; all seven CI installation
steps pin the same version. The multithreaded WASM pipeline retains its existing
`nightly-2026-03-01` because it requires unstable `-Z build-std`. Only a target
check was run locally for WASM; the full browser/wasm-pack pipeline and remote
GitHub Actions were not run in this session. Docker was checked on Linux arm64,
not amd64.

The official `rust:1.100.0-bookworm` Docker tag was unavailable during the upgrade.
The Dockerfile therefore bootstraps from the existing Rust 1.91 Bookworm image,
explicitly installs and selects 1.100.0 before running cargo-chef or compiling
any project code. The bootstrap can be replaced with the official 1.100.0 image
once published. Local session/worktree and scratch directories are now excluded
from the Docker context; `.claude/` alone held 7.8 GiB on this machine.

## Reproduce

Build and save each binary from the same source tree before switching compilers:

```bash
cargo +1.97.1 build --locked --release -p gtfs-guru
cp target/release/gtfs-guru /tmp/gtfs-guru-1.97.1
cargo +1.100.0 build --locked --release -p gtfs-guru
cp target/release/gtfs-guru /tmp/gtfs-guru-1.100.0
python3 scripts/benchmark_toolchains.py \
  --baseline /tmp/gtfs-guru-1.97.1 \
  --candidate /tmp/gtfs-guru-1.100.0 \
  --runs 5 --threads 8 --out-dir output-rust-1.100 \
  benchmark-feeds/alexandria.zip benchmark-feeds/nysubway.zip \
  benchmark-feeds/paris.zip benchmark-feeds/ch.zip benchmark-feeds/de.zip \
  benchmark-feeds/il.zip benchmark-feeds/nl.zip
```

The measured old compiler was the local `stable` toolchain, verified as 1.97.1.
Install the named 1.97.1 toolchain to use the reproduction commands above.

Local raw samples, ZIP/binary hashes and comparison logs are in
`output-rust-1.100/results.json` and its sibling directories (gitignored).
Check logs are in `output-rust-1.100/checks/`.

## Input snapshots

| Feed | ZIP SHA-256 |
| --- | --- |
| alexandria.zip | `99bd3a6d3db34d15ad0a6aec9f7347720367302c420a935bc1b2c6f3e40e4e52` |
| nysubway.zip | `25849da08cf08a8b4e2d3877be7b5364e60f417e15a66e75858636d3478def71` |
| paris.zip | `4bb7029f4174bd25ae03cc1d0abcee1d1cfa18aab4829a0b48c4b99d2822e70b` |
| ch.zip | `6f9751680f749bb14c46c7783f1c9ab0b7180f2b018e54bc76808c03aa1c4b75` |
| de.zip | `4726bea5c529ba7be8dd64cbe008a3265db2aece5c425b24a61d11255474db1f` |
| il.zip | `0da6e2d286212234dc7fb7d5a19d788a4d040f1e55322e0e54962729895586d6` |
| nl.zip | `8b3a8d2d4005181a319465de771211237dd2a109e7b0e186c4911915ad90043d` |

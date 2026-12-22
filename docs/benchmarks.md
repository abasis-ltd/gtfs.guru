# Benchmarks

On the two large real-world feeds below, `gtfs.guru` 1.3.0 is **7.0–8.7× faster
than the canonical Java validator** 9.0.1. On small feeds, where JVM startup
dominates instead of the validation work, the gap widens to a
[median of 51× and up to 81×](#small-feeds).

| Feed | Size | `gtfs.guru` 1.3.0 | canonical `gtfs-validator` 9.0.1 | Speed-up |
| :--- | :--- | ---: | ---: | ---: |
| SBB Switzerland 2026-01-05 | 79 MB zip · 735 MB unpacked · 13.0M `stop_times.txt` rows | **2.28 s** (2.27–2.69) | 19.78 s (19.57–20.05) | 8.7× |
| OVapi NL 2026-01-03 | 195 MB zip · 1.22 GB unpacked · 15.6M `stop_times.txt` rows | **3.01 s** (2.97–3.24) | 21.00 s (20.93–22.12) | 7.0× |

Median and range of 5 runs for `gtfs.guru` and 3 for the canonical validator.
On both feeds the two tools reported the same notice codes with the same totals.

## Memory

`gtfs.guru` has almost no fixed cost, so it needs far less memory on small
feeds. On large feeds the feed itself dominates and the two are close. Peak
memory is the maximum resident set size; the Java runs use `-Xmx6G`.

| Feed | Zip size | `gtfs.guru` 1.3.0 | canonical `gtfs-validator` 9.0.1 |
| :--- | ---: | ---: | ---: |
| Test corpus, median of 326 feeds | 1.6 KB | 18 MB | 270 MB |
| mdb-84-202507290024 | 302 KB | 53 MB | 362 MB |
| tld-716-202605010025 | 499 KB | 93 MB | 512 MB |
| mdb-503-202608120101 | 643 KB | 105 MB | 443 MB |
| mdb-763-202608070128 | 1.8 MB | 205 MB | 721 MB |
| tdg-81394-202608130137 | 2.2 MB | 231 MB | 800 MB |
| nysubway | 5.6 MB | 405 MB | 891 MB |
| paris | 10.5 MB | 440 MB | 812 MB |
| mdb-502-202608120116 | 20.1 MB | 1020 MB | 1148 MB |
| mdb-205-202608090105 | 24.4 MB | 1014 MB | 1193 MB |
| tdg-83024-202608140131 | 26.5 MB | 1220 MB | 1337 MB |
| SBB Switzerland | 79 MB | 3.3 GB | 4.2 GB |
| OVapi NL | 195 MB | 4.0 GB | 3.3 GB |

The `mdb-`, `tdg-` and `tld-` feeds are from the
[real-world parity corpus](real-world-parity.md). Middle rows: one Java run and
the median of three `gtfs.guru` runs.

The Java figure depends on the heap limit and on when the garbage collector
runs. Before December 2026 the website quoted about 150 MB for `gtfs.guru` and
1.5 GB for Java on the OVapi feed. Neither figure could be reproduced.

!!! warning "What this does and does not measure"
    These are wall-clock times for each tool running its own full validation
    pipeline. Rule sets and report formats differ between the three validators,
    so this is **not** a per-rule apples-to-apples comparison.

## Small feeds

The table above is the case where the validation work dominates. On a small
feed nothing dominates but process startup, and that is where the gap is
widest: the canonical validator spends over a second on the JVM before it
reads a row, while `gtfs.guru` has already finished and written its report.

Measured across this repository's own corpus — every case in
`test-gtfs-feeds/` (326 feeds, median 1.6 KB, largest 440 KB), each run 3
times, median kept:

| | canonical `gtfs-validator` 9.0.1 | `gtfs.guru` 1.3.0 |
| :--- | ---: | ---: |
| Median wall time | 0.56 s | **0.0106 s** |
| Range | 0.50–0.87 s | 0.0099–0.0397 s |

| Speed-up | min | p25 | median | p75 | p90 | max |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `gtfs.guru` vs canonical | 22× | 29× | **51×** | 54× | 59× | 81× |

The corpus has 327 feeds; the one on which the canonical validator exits with an
error is left out. The widest speed-up is on
`warnings/shapes/stop_too_far_from_shape`; the narrowest is on
`real-world/boston_mbta_pathways.zip`.

This ratio says as much about the JVM as about either validator, which is
exactly the point for anyone validating a feed in a pre-commit hook, a
per-branch CI job, or an editor save action: the fixed cost is paid on every
run, and on a small feed it *is* the run.

## Reproducing the small-feed numbers

```bash
cargo build --release -p gtfs-guru
scripts/real_world_parity.py jar          # the pinned 9.0.1 baseline
scripts/benchmark_small_feeds.py --jar benchmark-feeds/gtfs-validator-9.0.1-cli.jar \
  --reps 3 --json /tmp/small-feeds.json
```

Both tools run their normal pipeline and write their normal report files;
stdout and stderr are discarded so terminal logging is not timed; and the Java
run passes `--skip_validator_update` so its online version check is not counted
as validation time. A case counts only when the Java baseline exits 0 —
`gtfs.guru`'s exit code is a severity gate, not a failure signal.

The ratio is what travels between machines; the seconds are not.

## Setup

Measured in December 2026 on an Apple M5 Max with a warm page cache. Every tool
validates the feed end-to-end and writes its normal report files; stdout and stderr were
redirected to `/dev/null` so terminal progress logging does not dominate the
measurement.

| Tool | Version | Invocation |
| --- | --- | --- |
| `gtfs.guru` | 1.3.0, `cargo build --release -p gtfs-guru` | `RAYON_NUM_THREADS=8`, `--threads 8`, `--skip_validator_update` |
| [`MobilityData/gtfs-validator`](https://github.com/MobilityData/gtfs-validator) | 9.0.1 | OpenJDK 21, `--threads 8`, `--skip_validator_update`, `-Xmx6G` |

## Reproducing

The feeds are the SBB timetable published for 2026 (`feed_version` "Fahrplan
2026") and the OVapi feed with `feed_version` 9206. Any large feed will do.

```bash
RAYON_NUM_THREADS=8 gtfs-guru -i nl.zip -o /tmp/gtfs-guru-nl \
  --skip_validator_update --threads 8
```

```bash
java -Xmx6G -jar gtfs-validator-9.0.1-cli.jar -i nl.zip -o /tmp/gtfs-validator-nl \
  --skip_validator_update --threads 8
```

Note that `--threads` is report metadata kept for Java compatibility; it is
`RAYON_NUM_THREADS` that sizes the thread pool. See
[Parallelism](usage.md#parallelism).

## Earlier measurements

Measured on an Apple M3 Pro with an earlier `gtfs.guru` release, the canonical
validator 8.0.1 and [`gtfsvtor`](https://github.com/mecatran/gtfsvtor) 1.0.3.
`gtfsvtor` has not been measured again since. Do not compare these seconds with
the tables above: the machine, the feeds and the versions all differ.

| Feed | Size | `gtfs.guru` | `gtfsvtor` 1.0.3 | canonical `gtfs-validator` 8.0.1 |
| :--- | ---: | ---: | ---: | ---: |
| MBTA Boston | 38 MB zip · 295 MB unpacked · 5.4M `stop_times.txt` rows | **2.32 s** (n=5) | 6.13 s (n=3) | 10.60 s (n=3) |
| OVapi NL 2026-06-09 | 198 MB zip · 1.27 GB unpacked · 16.0M `stop_times.txt` rows | **9.75 s** (n=5) | 21.66 s (n=3) | 65.18 s (n=3) |

## Rust toolchain comparison

See the [November 2026 toolchain benchmark](benchmarks-rust-1.100.md) for a
comparison of Rust 1.97.1 and 1.100.0 against the same CLI source and feeds.

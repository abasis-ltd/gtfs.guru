# GTFS-Realtime support: MVP plan

## Usage

Validate one GTFS-Realtime protobuf snapshot alongside its GTFS Schedule
ZIP or directory. The report combines schedule, realtime, and cross-reference
findings.

```bash
gtfs-guru rt --rt tripupdates.pb -i static.zip -o out --sarif report.sarif.json
gtfs-guru rt --rt-url https://example.com/tripupdates.pb --no-static --stdout
```

`-o` writes `report.json`, `report.html`, and `system_errors.json`.
`--fail-on error` exits 2 after writing the reports if there are errors.
`--no-static` runs realtime checks and records that all 14 cross-checks were
skipped. A schedule with unreadable reference tables runs the checks for
available tables and records a partial result. `--rt-at` takes the capture time
of a local file in RFC3339 format. `--rt-max-age` defaults to 90 seconds.

Realtime notice samples include `entityPath`, the protobuf path in the
snapshot being validated. Repeated fields use zero-based indices, for example
`entity[3].trip_update.stop_time_update[5].arrival.time`. Existing notice
fields such as `fieldName`, `entityId`, and `tripId` are still available.

In `report.html`, expand a realtime notice and choose **Inspect record** on
an affected row. The dialog shows the protobuf path, available IDs and a
record excerpt from the validated snapshot. Stop-time excerpts show arrival
and departure together. Unrelated repeated collections are omitted. The
excerpts travel with the HTML file and can be opened offline.

Use `rt inspect` with the same local snapshot to print the field or a parent
record as JSON.

```bash
gtfs-guru rt inspect --rt tripupdates.pb --path 'entity[206].trip_update.stop_time_update[5].arrival.time'
gtfs-guru rt inspect --rt tripupdates.pb --path 'entity[206].trip_update.stop_time_update[5]'
```

The output uses protobuf field names and represents 64-bit integers as decimal
strings. A missing singular field prints `null`. An empty repeated field prints
`[]`. An invalid path or an out-of-range index exits 1 with a diagnostic on
stderr.

MCP exposes the same checks as `validate_gtfs_rt` with `source` and optional
`scheduleSource`. The Python binding is `gtfs_guru.validate_rt(rt_path,
static_path=None)`. The vendored protobuf schema is pinned to
[google/transit@474750a](https://github.com/google/transit/blob/474750a163088673df718838d4a1bb093391f9af/gtfs-realtime/proto/gtfs-realtime.proto).

## Consecutive snapshots

Pass the earlier capture of the same RT feed with `--previous-rt`. Supply the
current capture using `--rt` or `--rt-url`. The flags identify the captures even if the previous header time is later.

```bash
gtfs-guru rt --previous-rt previous.pb --rt current.pb --no-static -o out
```

The current snapshot gets all normal checks. If both header timestamps are
present and nonzero, changed protobuf bytes with equal timestamps produce
E017. A decreasing timestamp produces E018. Identical bytes and advancing
timestamps pass both checks. The findings include both timestamps and the
previous source. The JSON summary also identifies the earlier capture.

The Java parity replay starts with the frozen King County Metro Alerts feed,
changes one alert's end time by one second, repeats that exact update, moves
the header back one second, and returns it to its original time. The runner
checks every Rust and Java RT count. Java skips the duplicate file entirely.
To repeat it locally with the published archive:

```bash
uv run --with gtfs-realtime-bindings==3.0.0 --with protobuf==7.36.2 python scripts/rt_parity_sequences.py
```

## Puget Sound test

King County Metro in Seattle uses the same [schedule and Trip Updates URLs as
OneBusAway Pocket](https://github.com/OneBusAway/pocket/blob/a644505e4b5aa1183e04add353c77163d7fc19f7/pocket.example.toml#L8-L10).
The captured pair is stored locally under
`benchmark-feeds/puget-sound/2026-12-05T150156Z/`. The realtime header is
dated 2026-12-05 15:01:41 UTC and the download completed around 15:01:56 UTC.
The schedule version is `FAL26-161.6`.

| File | Bytes | SHA-256 |
| --- | ---: | --- |
| `static.zip` | 10,790,867 | `dbcea36bdf4dca4f22f6e5d55255a8e2a6ed95f296826871363d78b0e0500872` |
| `tripupdates.pb` | 731,688 | `0fbec0a4401b879fd8a9d864b2f7d273e27cf48b19d204471eca2533d5024249` |

```bash
cargo test -p gtfs-guru-rt --test puget_sound -- --ignored
```

Set `GTFS_GURU_PUGET_SOUND_DIR` if the exact pair is stored elsewhere. The
upstream URLs change over time. The archived test expects 711 entities and
asserts the counts below. It changes one trip ID in memory to confirm the
schedule cross-check detects the resulting unmatched trip. Both raw files stay
outside Git.

| Rule | GTFS Guru | MobilityData Java |
| --- | ---: | ---: |
| E022 – non-increasing prediction times between stops | 28 | 28 |
| W001 – missing timestamp | 437 | 437 |
| W002 – missing vehicle ID | 435 | 435 |
| W009 – implicit schedule relationship | 1,422 | 1,403 |

The [Java validator at 7041fa3](https://github.com/MobilityData/gtfs-realtime-validator/tree/7041fa3fcaf674bf730e17325c179d329cdff6f2)
reported the same E022, W001 and W002 totals. E022 counts each pair of
absolute times that is equal or decreasing, using the last known arrival and
departure from earlier stops. Delays alone do not supply absolute times.

W009 reports missing values in trip descriptors and at most one stop warning
per trip update. The Rust check finds the first affected stop on each trip.
The [Java loop at this revision](https://github.com/MobilityData/gtfs-realtime-validator/blob/7041fa3fcaf674bf730e17325c179d329cdff6f2/gtfs-realtime-validator-lib/src/main/java/edu/usf/cutr/gtfsrtvalidator/lib/validation/rules/TripDescriptorValidator.java#L127-L139)
uses the feed-wide warning list to stop scanning. The snapshot contains 711
implicit trip descriptors and 711 trips with at least one implicit stop
relationship. In 19 of those trips the first stop is explicit and a later
one is implicit, accounting for the difference between the reports.

## Additional Mobility Database snapshots

The [public catalog](https://github.com/MobilityData/mobility-database-catalogs#browsing-and-consuming-the-spreadsheet)
lists the schedule association in `static_reference`. The table covers
nonempty snapshots downloaded on 2026-12-05 at 17:44 UTC using those
associations. Counts are GTFS Guru / Java.

| Provider | Schedule | Trip Updates | RT entities | E022 | W009 |
| --- | --- | --- | ---: | ---: | ---: |
| Victoria, BC Transit | [mdb-2571](https://mobilitydatabase.org/feeds/gtfs/mdb-2571) | [mdb-2573](https://mobilitydatabase.org/feeds/gtfs_rt/mdb-2573) | 378 | 7,867 / 7,867 | 0 / 0 |
| Montpellier, TaM | [tdg-84199](https://mobilitydatabase.org/feeds/gtfs/tdg-84199) | [tdg-84200](https://mobilitydatabase.org/feeds/gtfs_rt/tdg-84200) | 440 | 116 / 116 | 0 / 0 |
| Málaga, EMT | [mdb-2212](https://mobilitydatabase.org/feeds/gtfs/mdb-2212) | [mdb-2214](https://mobilitydatabase.org/feeds/gtfs_rt/mdb-2214) | 244 | 0 / 0 | 488 / 483 |
| New York City Subway, ACE | [mdb-516](https://mobilitydatabase.org/feeds/gtfs/mdb-516) | [mdb-1630](https://mobilitydatabase.org/feeds/gtfs_rt/mdb-1630) | 132 | 0 / 0 | 187 / 187 |
| Kraków, trams | [mdb-1270](https://mobilitydatabase.org/feeds/gtfs/mdb-1270) | [mdb-2339](https://mobilitydatabase.org/feeds/gtfs_rt/mdb-2339) | 250 | 0 / 0 | 250 / 250 |
| Adelaide Metro | [mdb-660](https://mobilitydatabase.org/feeds/gtfs/mdb-660) | [mdb-1773](https://mobilitydatabase.org/feeds/gtfs_rt/mdb-1773) | 16 | 0 / 0 | 16 / 16 |
| Nantes, Naolib | [tdg-84101](https://mobilitydatabase.org/feeds/gtfs/tdg-84101) | [tdg-84184](https://mobilitydatabase.org/feeds/gtfs_rt/tdg-84184) | 624 | 0 / 0 | 0 / 0 |
| Eurostar | [tdg-82199](https://mobilitydatabase.org/feeds/gtfs/tdg-82199) | [tdg-83406](https://mobilitydatabase.org/feeds/gtfs_rt/tdg-83406) | 1,204 | 0 / 0 | 0 / 0 |
| Sound Transit | [mdb-3728](https://mobilitydatabase.org/feeds/gtfs/mdb-3728) | [mdb-3731](https://mobilitydatabase.org/feeds/gtfs_rt/mdb-3731) | 35 | 0 / 0 | 0 / 0 |

Victoria and Montpellier supply positive E022 cases. Málaga supplies another
example of the W009 stop-scan difference. The comparison JSON also records
the existing E002 difference in Montpellier (0 Rust / 7 Java).

[Cairns](https://mobilitydatabase.org/feeds/gtfs_rt/mdb-1702) served an empty
snapshot. For [Boston MBTA](https://mobilitydatabase.org/feeds/gtfs_rt/mdb-1604),
GTFS Guru produced a report, but Java stopped while loading the paired
schedule because its reader required `areas.txt.wkt`.

The exact inputs, capture timestamps, SHA-256 digests and reports are saved
locally under `benchmark-feeds/mobilitydb-rt/2026-12-05/`. Each provider has a
`capture.json` and the directory has an aggregate `comparison.json`.
For a new capture, pass the recorded time as GTFS Guru's `--rt-at` and set
the local protobuf's modification time to the same value before invoking the
[Java batch validator](https://github.com/MobilityData/gtfs-realtime-validator/blob/7041fa3fcaf674bf730e17325c179d329cdff6f2/gtfs-realtime-validator-lib/README.md#batch-processing).

## VehiclePositions and Alerts

E028 measures the ground distance to the schedule coverage bounds and reports
positions more than one mile outside them. It uses `shapes.txt`, with valid
stop coordinates as a fallback. E029 measures the shortest distance to a
segment of the scheduled trip's shape and reports distances above 200 m.
Positions outside coverage are reported under E028.

E029 accounts for `DETOUR` alerts in the snapshot or a companion Alerts file
from the same capture. Selectors match the trip or route and all supplied
qualifiers. The position timestamp determines whether the detour applies.
When the position has no timestamp, the check uses the feed header time and
then the capture time. The alert's `impact_period` takes precedence over
the legacy `active_period`.

```bash
gtfs-guru rt --rt vehiclepositions.pb --rt-alerts alerts.pb -i static.zip \
  --rt-at 2026-12-05T18:34:30Z --stdout
```

Use `-o out` in place of `--stdout` for the HTML maps. E028 groups coincident
positions in one coverage map. Each E029 record has a map with the GPS
position, the trip shape, and the closest point on that shape. The report
lists the alerts that accounted for positions beyond the E029 limit in
**Detours taken into account**.

The corpus includes two complete King County Metro snapshots captured at
2026-12-05 18:34:30 UTC and a one-field mutation of each. Both use the same
`mdb-1330` schedule as the Puget Sound TripUpdates fixture. The original
bytes, capture time, SHA-256 digests and each mutation path are pinned in
`scripts/rt_parity/corpus.json`.

| Source | Entities | Controlled change | Added notices (Rust / Java) |
| --- | ---: | --- | --- |
| [VehiclePositions, mdb-1542](https://mobilitydatabase.org/feeds/gtfs_rt/mdb-1542) | 402 | Entity `1796495640_18734`, bearing 270° to 361° | E027: 1 / 1 |
| [Alerts, mdb-1541](https://mobilitydatabase.org/feeds/gtfs_rt/mdb-1541) | 78 | Alert `82885`, first active period end 1798804740 seconds to 1798804740000 milliseconds | E001: 1 / 1 |

All other counts match the original snapshot for each validator. For both
VehiclePositions fixtures, E028 reports six records at `(0, 0)` in both
validators. The pinned Java batch run reports six E029 findings from the position
snapshot. The same snapshot alone gives four in GTFS Guru. Two vehicles
flagged by Java are about 177 m and 138 m from their trip shapes when measured
on the Earth in meters. Java constructs its buffer in degrees.
[Pinned Java implementation](https://github.com/MobilityData/gtfs-realtime-validator/blob/7041fa3fcaf674bf730e17325c179d329cdff6f2/gtfs-realtime-validator-lib/src/main/java/edu/usf/cutr/gtfsrtvalidator/lib/validation/GtfsMetadata.java)

The regression run supplies the frozen companion Alerts snapshot to GTFS Guru.
Alert `98487` covers the positions of vehicles `9645` and `9677`, reducing
the expected E029 count to two. The remaining vehicles are `7050` (664.1 m)
and `7430` (237.8 m). The [GTFS best practices](https://gtfs.org/documentation/realtime/realtime-best-practices/#position)
describe the 200 m threshold and the detour exception.

Three VehiclePositions have conflicting stop IDs and sequences. GTFS Guru checks
these under E045, while the pinned Java code applies E045 to TripUpdates.
Both tools find alert 90381 referencing unknown stop 71371. GTFS Guru reports
`rt_alert_unknown_entity` and Java reports E011.

## Synchronized realtime streams

Pass three local snapshots from the same observation to produce one report.
The schedule is processed once. Service Alerts are validated and also provide
detour context for Vehicle Positions.

```bash
gtfs-guru rt --trip-updates tripupdates.pb --vehicle-positions vehiclepositions.pb \
  --service-alerts alerts.pb -i static.zip --rt-at 2026-12-05T18:34:30Z -o out
```

E047 reports different vehicle IDs for the same trip instance. Pairing uses
`trip_id` and the available start date and time. Repeated IDs require a
unique matching instance. Duplicated Trip Updates use the new ID and
start date/time from `trip_properties`. Pairs missing an ID, unpaired
records, and skipped records have their own counters. The report shows the
header skew between the two feeds and retains the filename and protobuf
path for each side of a mismatch.
In the HTML report, expand **E047 · Vehicle ID mismatch** to see the IDs
side by side and open either snapshot record.

The Puget Sound capture in `benchmark-feeds/puget-sound/2026-12-05T183430Z/`
contains 905 Trip Updates, 402 Vehicle Positions, and 78 Service Alerts.
It uses the same schedule as the earlier Puget Sound pair. The Trip Updates
snapshot from this capture has SHA-256
`10a42e63af10f7755d5668437c74bdc0af87d99b1c03de40db1d9831bee2837e`.
All 402 paired vehicle IDs match. The two headers have the same timestamp.
There are 496 unpaired Trip Updates and seven updates for canceled trips.

**Transit scheduling, geographic, and real-time data provided by permission of King County**
([Transit Data Terms of Use](https://kingcounty.gov/en/dept/metro/rider-tools/mobile-and-web-apps#transit-data-terms-of-use)).

GitHub Actions replays this report using the existing 14-case corpus archive
and the [companion Trip Updates capture](https://github.com/abasis-ltd/gtfs.guru/releases/download/rt-corpus-2026-12-06/puget-sound-tripupdates-2026-12-05T183430Z.pb).
The replay verifies the pinned inputs, then changes vehicle ID `7050` to
`different-vehicle` in a temporary Vehicle Positions file. The control must
yield 401 matching pairs and a single E047 identifying both original field
paths. The `gtfs-realtime-parity` artifact includes the two combined reports
and their results under `synchronized/`.

```bash
cargo test -p gtfs-guru-rt --test puget_sound synchronized_king_county_metro_vehicle_ids -- --ignored
```

## Regression gate

`scripts/rt_parity/corpus.json` pins 14 cases (10 TripUpdates, two VehiclePositions and two Alerts)
with Mobility Database IDs, UTC capture times, expected entity
counts, file sizes and SHA-256 digests. It records exact realtime rule totals
for both tools. For TripUpdates, the differences (GTFS Guru minus Java) are +19 W009 on
King County Metro, +5 W009 on Málaga, and −7 E002 on Montpellier. A difference
that grows, shrinks, disappears, or moves to another feed or rule fails the gate.
Findings outside the mapped rule set are checked against each tool's own
baseline.

From the repo root, with the original files in `benchmark-feeds/`:

```bash
cargo build --locked --release -p gtfs-guru
python3 scripts/rt_parity.py check
```

The first full run builds the pinned Java validator using Git, a JDK and Maven.
Subsequent runs reuse the JAR under `benchmark-feeds/rt-parity-tools/`.
`check --mode self` checks the same Rust baselines without Java.
Reports, logs and verdicts are written to
`benchmark-feeds/rt-parity-actual/comparison.json` and its sibling directories.

To move the corpus to another machine or CI runner:

```bash
python3 scripts/rt_parity.py pack
python3 scripts/rt_parity.py check --archive benchmark-feeds/rt-parity-2026-12-06.zip
```

The 14-case gate requires the expanded archive. When publishing it, update
`GTFS_RT_CORPUS_URL` to the new artifact. The 10-case archive is pinned for
older versions.

The pack command verifies each file before writing the portable archive.
The runner also verifies every file from the archive before validation.
The GitHub workflow `GTFS-Realtime Parity` runs offline gate tests on pull
requests and pushes to main. It runs the full comparison when the repository
variable `GTFS_RT_CORPUS_URL` supplies an HTTPS URL for that archive, or when
`corpus_url` is supplied for a manual run. Keep the archived feeds outside
Git. Use the same frozen files for regressions and capture new snapshots
explicitly when expanding the corpus.

## Original implementation plan

## Scope

In: a single-shot validation of one RT message, from a `.pb` file or a URL,
optionally cross-checked against a static feed. 23 RT-only rules plus 12
cross-reference rules.

Out: monitoring and checks across multiple snapshots or separate realtime feeds,
the remaining cross-reference rules, and the browser and desktop GUI.

The initial MVP had 23 realtime rules, 12 cross-reference checks, and a configurable
snapshot age warning. The notice schema lists upstream rule IDs where there is
a direct counterpart.

## Crate layout

A new crate rather than a module inside the core. `gtfs_validator_core` is
already around 40k lines, and protobuf dependencies have no business in the
build of everyone who only validates a zip.

```
crates/gtfs_validator_rt/
  build.rs                     # protox -> prost codegen
  proto/gtfs-realtime.proto    # vendored official schema
  src/
    lib.rs
    feed.rs                    # RtFeed
    validator.rs               # RtValidator, RtValidatorRunner
    index.rs                   # static-feed indexes for cross-checks
    rules/
      mod.rs
      header.rs
      timestamps.rs
      trip_updates.rs
      vehicle_positions.rs
      alerts.rs
      cross_static.rs
```

The dependency runs one way: `gtfs_validator_rt` depends on
`gtfs_validator_core`, never the reverse. The core stays unaware of RT.

### Protobuf bindings

Generate them rather than depending on the [`gtfs-rt`](https://crates.io/crates/gtfs-rt)
crate. That crate's last release is 0.5.0 from March 2024 — two years without
an update while the RT spec kept moving.

`gtfs-realtime.proto` is a single official file. Compiling it with `protox`
(a pure-Rust protobuf compiler) instead of `prost-build` keeps `protoc` out of
the CI image. `prost` generates safe code, so `#![forbid(unsafe_code)]` holds.

## Types

```rust
pub struct RtFeed {
    pub message: FeedMessage,       // prost-generated
    pub source: RtSource,           // File(PathBuf) | Url(String)
    pub fetched_at: DateTime<Utc>,  // for freshness rules
}

pub trait RtValidator: Send + Sync {
    fn name(&self) -> &'static str;
    fn validate(
        &self,
        rt: &RtFeed,
        static_feed: Option<&GtfsFeed>,
        notices: &mut NoticeContainer,
    );
}
```

`static_feed` is an `Option` on purpose: an RT feed alone must still yield the
23 RT-only rules. When it is absent the cross-checks are skipped, and the
report has to say so in as many words rather than falling silent.

The runner is a fresh, sequential one. The rayon fan-out, panic catching, and
timing collection in `ValidatorRunner` (`crates/gtfs_validator_core/src/validator.rs`)
exist for feeds with millions of `stop_times.txt` rows; 35 rules over a few
megabytes finish in milliseconds. Making the existing runner generic over the
feed type would touch all 110 static rules for no gain.

## Notices

`NoticeContainer` and `ValidationNotice` are reused unchanged.
`ValidationNotice` (`crates/gtfs_validator_core/src/notice.rs`) already keeps
`file`, `row`, and `field` optional and carries a free-form `context` map, which
is exactly the shape RT needs:

- `file` — the source name
- `row` — left empty
- `context` — `entityId`, `tripId`, `vehicleId`, `stopId`, `stopSequence`,
  `timestamp`

Notice codes follow the existing snake_case convention (`service_never_active`,
`pathway_loop`), not the canonical `E001` form. The exported realtime notice schema includes
`canonicalRuleId` for direct MobilityData counterparts. The realtime crate
generates this schema from the same catalog as the emitted notices.

## Indexes for cross-checks

`GtfsFeed` (`crates/gtfs_validator_core/src/feed.rs`) already maintains
`stop_times_by_trip`, which covers the expensive half. `index.rs` builds the
rest once per run:

- `trip_id` → `&Trip`
- `stop_id` → `&Stop`, including `location_type` so RT references to a station
  instead of a platform can be caught
- `route_id` → `&Route`
- the set of `trip_id`s appearing in `frequencies.txt`, since frequency-based
  trips validate differently

## Rules

### RT-only (23)

Timestamp handling (POSIX form, not in the future, present in both the header
and the entities), `gtfs_realtime_version` in the header, `incrementality`,
`is_deleted` inside a `FULL_DATASET`, `stop_time_update` ordering by
`stop_sequence`, increasing predicted times between stops, departure preceding
arrival, presence of `stop_id` or `stop_sequence`, explicit
`schedule_relationship` and agreement with the presence of times, coordinate
and bearing ranges, and `vehicle.id` presence and uniqueness.

### Cross-reference with static (12)

1. RT `trip_id` missing from `trips.txt`
2. RT `route_id` missing from `routes.txt`
3. RT `route_id` disagrees with the trip's `route_id` in the static feed
4. RT `stop_id` missing from `stops.txt`
5. RT `stop_id` points at a station rather than a platform (`location_type != 0`)
6. RT `stop_sequence` does not exist on that trip
7. the `stop_id`/`stop_sequence` pair contradicts the schedule
8. RT `direction_id` disagrees with the static feed
9. `start_date` falls outside the trip's service period
10. `start_time` disagrees with the schedule for a non-frequency trip
11. a frequency-based trip carries no `start_time`
12. an Alert `informed_entity` references entities that do not exist

Pin each rule to its canonical E-code against
[RULES.md](https://github.com/MobilityData/gtfs-realtime-validator/blob/master/RULES.md)
during implementation. Do not map them from memory.

## Surfaces

### CLI

A subcommand, not a flag on the default run:

```bash
gtfs-guru rt --rt feed.pb -i static.zip -o ./out
gtfs-guru rt --rt-url https://example.com/tripupdates.pb --no-static
```

`crates/gtfs_validator_cli/src/main.rs` is already 1869 lines in a single file.
The subcommand goes in its own module, which is a reasonable place to start
breaking that file up.

`--fail-on`, `--sarif`, `--stdout`, and the JSON report are reused as they are.
The RT report keeps the existing structure with its own section.

### MCP

One new tool, `validate_gtfs_rt`, answering in the same shape as
`validate_gtfs`: exact grouped totals plus up to three concrete examples per
code and severity. URL fetching stays behind the existing `--allow-url`.

### Python

`gtfs_guru.validate_rt(rt_path, static_path=None)`, returning the same report
object as `validate`.

### WASM and GUI

Untouched in the MVP.

## Tests

1. Unit fixtures: build a `FeedMessage` in code, assert the rule fires, then
   assert it stays quiet on the valid variant. Cover both valid and invalid values for each rule.
2. Golden test: the demo feed from `scripts/build_demo_feed.py` paired with a
   constructed RT message carrying known defects, against a checked-in JSON
   report.
3. Parity: run 10 to 15 live RT feeds from the Mobility Database through both
   this and the canonical Java validator and reconcile the differences one by
   one. This is what earns trust in the rule set.

## Schedule

Roughly two to three weeks for one developer.

| Week | Work |
| :--- | :--- |
| 1 | Crate, protox codegen, `RtFeed`, `RtValidator` and its runner, CLI subcommand, report section. One rule wired end to end, from parsing through to HTML and SARIF. |
| 2 | The 23 RT-only rules, with tests. |
| 3 | Indexes, the 12 cross-reference rules, 35 exported notice definitions, MCP tool, Python binding, parity run, documentation. |

Week 1 carries the risk. It is about threading a new kind of entity through
reporting machinery built around CSV rows. Once a single rule reaches HTML and
SARIF, the rest is mechanical.

## Decisions to make before starting

**Freshness without a monitoring mode.** "The header timestamp is too old"
needs only the message and the current time, so it fits the MVP, but the
threshold is arbitrary. Proposal: a hard default of 90 seconds, overridable
with `--rt-max-age`.

**How to express "no static feed".** Either an explicit `--no-static` flag or
simply omitting `-i`. The second is quieter, but a user can then miss that 12
rules never ran. Proposal: require the flag, and print a line in the report —
"12 cross-checks skipped: no static feed given".

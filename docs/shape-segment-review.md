# Reviewing long shape segments

GTFS Guru reports `large_shape_segment` in `--thorough` mode when consecutive vertices of the same shape lie more than 30 km apart. Each shape gets one warning with the longest segment, its CSV rows, its sequence numbers, a line for the map and the total number of qualifying segments. Where available, the report also includes both cumulative distances in the producer's units. A long straight segment can represent intentional simplification. Check the underlying path before editing a shape.

## Calibration on 6 December 2026

Both full feeds were processed by the release-mode CLI with `--thorough --date 2026-12-06 --skip_validator_update`. A separate CSV scan counted all qualifying segments. It also collected the routes and stops of the trips using each flagged shape.

| Feed snapshot | Shapes checked | Shapes flagged | Segments over 30 km |
|---|---:|---:|---:|
| MBTA, Winter 2027, version D, 3 December | 1,508 | 0 | 0 |
| OVapi NL, version 9744, 5 December | 16,993 | 109 | 323 |

All OVapi findings were on rail services. The 323 occurrences span 10 routes and 83 distinct straight segments when identical endpoints are counted once regardless of direction. At 60 km the same feed yields 235 occurrences on 99 shapes. At 90 km there are 161 on 72 shapes.

**Distance consistency.** Every flagged OVapi segment spans 31.18–501.34 km geographically, while the difference in its two published `shape_dist_traveled` values is exactly 200. GTFS leaves distance units to the producer. To establish scale independently, we took ordinary adjacent segments of 50–2,000 m on each affected shape with positive reported distance increments. Each shape had at least 113 such segments. The per-shape median reported units per geographic meter ranged from 1.001 to 1.004. Thus all 323 findings also have a cumulative-distance discrepancy. The repeated value suggests a producer convention or fallback. Its cause requires confirmation by OVapi.

**Examples.** Shape `1740716` on Hengelo–Bielefeld runs approximately 201 km away from Wissingen and then 190 km back towards Melle. Its two outer vertices are about 12 km apart, at served stops. The middle vertex is 167 km from the nearest stop served on the shape. This points to a misplaced vertex. Conversely, 122 of the 323 segments have both endpoints within 1 km of stops served by the shape, with no scheduled stop strictly inside the reported distance interval. On shape `1741364` these endpoints are Marne-la-Vallée-Chessy and Chambéry. A producer may intentionally connect stations with a straight line. The distance discrepancy also applies to these segments.

**False positives.** Both snapshots support checking the flagged data. They do not establish the percentage of incorrect alignments. The MBTA snapshot provides no positive examples, every positive example comes from one rail feed, and independent track geometry or producer confirmation would be needed to label the ambiguous cases. A correctly represented direct ferry crossing longer than 30 km can trigger the same warning.

## Input identity

| Source | SHA-256 of ZIP |
|---|---|
| [MBTA Schedule](https://cdn.mbta.com/MBTA_GTFS.zip) | `9a71635b9d76190614c353ce692eaef6e06e1feecbb5e379c1f90747e384992c` |
| [OVapi dated snapshot](https://gtfs.ovapi.nl/nl/NL-20261205.gtfs.zip) | `a6ebcc0bf91b3a7d945f24cb418625915ca97572007a947921f14bc299db809c` |

//! Geometry on the sphere, on plain coordinates and unit vectors.
//!
//! Points, projections and distances follow the S2 library operation for
//! operation, because the canonical validator is built on it. Nothing here
//! knows how a feed stores its points.

use super::s2_earth::{self, EARTH_RADIUS_METERS};

#[derive(Debug, Clone, Copy)]
pub(super) struct LatLng {
    pub(super) lat: f64,
    pub(super) lon: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Vec3 {
    x: f64,
    y: f64,
    z: f64,
}

impl Vec3 {
    const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    fn cross(self, other: Self) -> Self {
        Self {
            x: self.y * other.z - self.z * other.y,
            y: self.z * other.x - self.x * other.z,
            z: self.x * other.y - self.y * other.x,
        }
    }

    fn norm(self) -> f64 {
        self.dot(self).sqrt()
    }

    fn scale(self, factor: f64) -> Self {
        Self {
            x: self.x * factor,
            y: self.y * factor,
            z: self.z * factor,
        }
    }

    fn add(self, other: Self) -> Self {
        Self {
            x: self.x + other.x,
            y: self.y + other.y,
            z: self.z + other.z,
        }
    }

    fn sub(self, other: Self) -> Self {
        Self {
            x: self.x - other.x,
            y: self.y - other.y,
            z: self.z - other.z,
        }
    }

    fn norm2(self) -> f64 {
        self.dot(self)
    }
}

/// Number of segments that share one [`Cap`].
const SEGMENTS_PER_CAP: usize = 16;

/// Allowance for rounding in comparisons of chords. On the ground it is six
/// micrometres, which lets hardly any segment through, and it is still a
/// thousand times the rounding error.
const ROUNDING: f64 = 1e-12;

/// The widest radius at which a cap surely holds the segments between its
/// points, a little less than the chord of a hemisphere, √2. In a wider cap the
/// shorter arc between two points on the rim may run around the outside.
const WIDEST_CAP: f64 = 1.4;

/// A line of great-circle segments that finds the ones near a point.
///
/// The answers are those of a scan over all segments, measured on the sphere.
/// Degrees would not do: a degree of longitude shrinks towards the poles, so
/// the segment nearest in degrees is often not the nearest one.
#[derive(Debug, Clone)]
pub(super) struct Polyline {
    vertices: Vec<Vec3>,
    caps: Vec<Cap>,
}

/// A segment of a [`Polyline`] as seen from a point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct NearSegment {
    /// Index of the vertex the segment starts at.
    pub(super) index: usize,
    /// Where the segment comes nearest to the point.
    pub(super) nearest: Vec3,
    /// Distance from there to the point in meters.
    pub(super) distance: f64,
}

impl Polyline {
    pub(super) fn new(vertices: Vec<Vec3>) -> Self {
        let segments = vertices.len().saturating_sub(1);
        let caps = (0..segments)
            .step_by(SEGMENTS_PER_CAP)
            .map(|first| Cap::around(&vertices[first..=segments.min(first + SEGMENTS_PER_CAP)]))
            .collect();
        Self { vertices, caps }
    }

    pub(super) fn vertex(&self, index: usize) -> Vec3 {
        self.vertices[index]
    }

    /// The segment nearest to `from`, the first one if several are equally
    /// near. Segments with a coordinate that is not a number do not count.
    pub(super) fn nearest_segment(&self, from: Vec3) -> Option<NearSegment> {
        // Every cap holds a part of the line, so the line comes at least as
        // near as the far side of the nearest cap.
        let reach = self
            .caps
            .iter()
            .map(|cap| cap.center.sub(from).norm() + cap.radius)
            .fold(f64::INFINITY, f64::min);
        self.segments_in_reach(from, reach)
            .min_by(|a, b| a.distance.total_cmp(&b.distance))
    }

    /// The segments that come within `meters` of `from`, in line order.
    pub(super) fn segments_within(
        &self,
        from: Vec3,
        meters: f64,
    ) -> impl Iterator<Item = NearSegment> + '_ {
        let half_angle = meters / EARTH_RADIUS_METERS / 2.0;
        let reach = 2.0 * half_angle.min(std::f64::consts::FRAC_PI_2).sin();
        self.segments_in_reach(from, reach)
            .filter(move |segment| segment.distance <= meters)
    }

    /// The segments that come within the chord `reach` of `from`, in line
    /// order. Rounding may add a segment just beyond it but never drops one.
    fn segments_in_reach(&self, from: Vec3, reach: f64) -> impl Iterator<Item = NearSegment> + '_ {
        let reach = reach + ROUNDING;
        let segments = self.vertices.len().saturating_sub(1);
        self.caps
            .iter()
            .zip((0..).step_by(SEGMENTS_PER_CAP))
            .filter(move |(cap, _)| !cap.is_beyond(from, reach))
            .flat_map(move |(_, first)| first..segments.min(first + SEGMENTS_PER_CAP))
            .filter_map(move |index| {
                let nearest = closest_point_on_segment_vec(
                    from,
                    self.vertices[index],
                    self.vertices[index + 1],
                );
                // The chord is cheap, the distance takes an arctangent.
                (nearest.sub(from).norm() <= reach).then(|| NearSegment {
                    index,
                    nearest,
                    distance: distance_meters_vec(from, nearest),
                })
            })
    }
}

/// Spherical cap around a run of segments. The radius is a chord of the unit
/// sphere: chords are cheap and obey the triangle inequality.
#[derive(Debug, Clone, Copy)]
struct Cap {
    center: Vec3,
    radius: f64,
}

impl Cap {
    fn around(points: &[Vec3]) -> Self {
        let center = s2_normalize(points.iter().copied().fold(Vec3::ZERO, Vec3::add));
        let radius = points
            .iter()
            .map(|point| point.sub(center).norm())
            .fold(0.0, f64::max);
        Self {
            center,
            // A radius of 2 takes in the whole sphere.
            radius: if radius > WIDEST_CAP { 2.0 } else { radius },
        }
    }

    /// Whether every point of the cap is farther than `reach` from the given
    /// one. False if a coordinate is not a number, because the other segments
    /// of the run still count.
    fn is_beyond(&self, from: Vec3, reach: f64) -> bool {
        self.center.sub(from).norm() - self.radius > reach
    }
}

pub(super) fn approx_equals(a: LatLng, b: LatLng) -> bool {
    (a.lat - b.lat).abs() < 1e-9 && (a.lon - b.lon).abs() < 1e-9
}

pub(super) fn lat_lng_to_vec(point: LatLng) -> Vec3 {
    let lat = point.lat.to_radians();
    let lon = point.lon.to_radians();
    let cos_lat = lat.cos();
    Vec3 {
        x: cos_lat * lon.cos(),
        y: cos_lat * lon.sin(),
        z: lat.sin(),
    }
}

/// `new S2LatLng(S2Point)`: `atan2(z, sqrt(x² + y²))` and `atan2(y, x)` on
/// the point as given, so reported match coordinates round the same way.
fn vec_to_lat_lng(point: Vec3) -> LatLng {
    let lat = point
        .z
        .atan2((point.x * point.x + point.y * point.y).sqrt());
    let lon = point.y.atan2(point.x);
    LatLng {
        lat: lat.to_degrees(),
        lon: lon.to_degrees(),
    }
}

/// `S2LatLng.getDistance` (haversine on lat/lng) times the Earth radius, which
/// is what `ShapePoints.fromGtfsShape` accumulates along the shape; every
/// other distance in the matcher goes through the S2Point angle.
pub(super) fn lat_lng_distance_meters(a: LatLng, b: LatLng) -> f64 {
    s2_earth::distance_meters(a.lat, a.lon, b.lat, b.lon)
}

fn angular_distance(a: Vec3, b: Vec3) -> f64 {
    let cross = a.cross(b);
    let sin = cross.norm();
    let cos = a.dot(b);
    sin.atan2(cos)
}

pub(super) fn distance_meters_vec(a: Vec3, b: Vec3) -> f64 {
    angular_distance(a, b) * EARTH_RADIUS_METERS
}

/// Distance from a point to the shorter great-circle arc between two endpoints.
/// Coordinates are (latitude, longitude) in degrees.
pub fn distance_to_segment_meters(point: (f64, f64), left: (f64, f64), right: (f64, f64)) -> f64 {
    nearest_point_on_segment(point, left, right).1
}

/// Closest (latitude, longitude) in degrees on the shorter great-circle arc,
/// together with its distance from the input point in meters.
pub fn nearest_point_on_segment(
    (lat, lon): (f64, f64),
    (left_lat, left_lon): (f64, f64),
    (right_lat, right_lon): (f64, f64),
) -> ((f64, f64), f64) {
    let (nearest, distance) = closest_point_on_segment(
        LatLng { lat, lon },
        LatLng {
            lat: left_lat,
            lon: left_lon,
        },
        LatLng {
            lat: right_lat,
            lon: right_lon,
        },
    );
    ((nearest.lat, nearest.lon), distance)
}

fn closest_point_on_segment(point: LatLng, left: LatLng, right: LatLng) -> (LatLng, f64) {
    let p = lat_lng_to_vec(point);
    let a = lat_lng_to_vec(left);
    let b = lat_lng_to_vec(right);
    let closest = closest_point_on_segment_vec(p, a, b);
    let matched = lat_lng_on_segment(closest, (left, a), (right, b));
    (matched, distance_meters_vec(p, closest))
}

/// Coordinates of a point on the segment between `left` and `right`, both given
/// as coordinates and as vector. An end keeps the coordinates it has: the way
/// back from its vector would round them.
pub(super) fn lat_lng_on_segment(
    point: Vec3,
    (left, a): (LatLng, Vec3),
    (right, b): (LatLng, Vec3),
) -> LatLng {
    if point == a {
        left
    } else if point == b {
        right
    } else {
        vec_to_lat_lng(point)
    }
}

/// `S2EdgeUtil.getClosestPoint(x, a, b)` from s2-geometry 2.0.0, operation
/// for operation, so near-ties on degenerate shapes (a polyline jittering
/// between two points centimetres apart) resolve the same way the canonical
/// validator resolves them. The projection uses `robustCrossProd`, the
/// on-edge test is two scalar triple products, and the endpoint fallback
/// compares squared chord distances.
fn closest_point_on_segment_vec(p: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let a_cross_b = s2_robust_cross_prod(a, b);
    let projected = p.sub(a_cross_b.scale(p.dot(a_cross_b) / a_cross_b.norm2()));
    if s2_ccw(a_cross_b, a, projected) && s2_ccw(projected, b, a_cross_b) {
        s2_normalize(projected)
    } else if s2_distance2(p, a) > s2_distance2(p, b) {
        b
    } else {
        a
    }
}

/// `S2.robustCrossProd`: `(b + a) x (b - a)`, or `ortho(a)` when that is zero.
fn s2_robust_cross_prod(a: Vec3, b: Vec3) -> Vec3 {
    let x = b.add(a).cross(b.sub(a));
    if x.x == 0.0 && x.y == 0.0 && x.z == 0.0 {
        s2_ortho(a)
    } else {
        x
    }
}

/// `S2.ortho`: a unit vector orthogonal to `a`, chosen from a fixed basis by
/// the largest component of `a`.
fn s2_ortho(a: Vec3) -> Vec3 {
    let (ax, ay, az) = (a.x.abs(), a.y.abs(), a.z.abs());
    let largest = if ax > ay {
        if ax > az {
            0
        } else {
            2
        }
    } else if ay > az {
        1
    } else {
        2
    };
    let k = if largest == 0 { 2 } else { largest - 1 };
    const BASES: [Vec3; 3] = [
        Vec3 {
            x: 1.0,
            y: 0.0053,
            z: 0.00457,
        },
        Vec3 {
            x: 0.012,
            y: 1.0,
            z: 0.00457,
        },
        Vec3 {
            x: 0.012,
            y: 0.0053,
            z: 1.0,
        },
    ];
    s2_normalize(a.cross(BASES[k]))
}

/// `S2EdgeUtil.ccw(a, b, c)` = `scalarTripleProduct(b, c, a) > 0`, that is
/// `(c x a) . b > 0`, in the same evaluation order.
fn s2_ccw(a: Vec3, b: Vec3, c: Vec3) -> bool {
    let (p, u, v) = (b, c, a);
    (u.y * v.z - u.z * v.y) * p.x + (u.z * v.x - u.x * v.z) * p.y + (u.x * v.y - u.y * v.x) * p.z
        > 0.0
}

/// `S2Point.normalize`: multiply by the reciprocal of the norm, not divide.
fn s2_normalize(p: Vec3) -> Vec3 {
    let norm = p.norm();
    let factor = if norm != 0.0 { 1.0 / norm } else { norm };
    p.scale(factor)
}

/// `S2Point.getDistance2`: squared chord length.
fn s2_distance2(x: Vec3, a: Vec3) -> f64 {
    let dx = x.x - a.x;
    let dy = x.y - a.y;
    let dz = x.z - a.z;
    dx * dx + dy * dy + dz * dz
}

pub(super) fn haversine_meters(a: LatLng, b: LatLng) -> f64 {
    distance_meters_vec(lat_lng_to_vec(a), lat_lng_to_vec(b))
}

pub(super) fn slerp_lat_lng(a: LatLng, b: LatLng, fraction: f64) -> LatLng {
    let a_vec = lat_lng_to_vec(a);
    let b_vec = lat_lng_to_vec(b);
    let mut dot = a_vec.dot(b_vec);
    if dot > 1.0 {
        dot = 1.0;
    } else if dot < -1.0 {
        dot = -1.0;
    }
    let theta = dot.acos();
    if theta.abs() < 1e-12 {
        return a;
    }
    let sin_theta = theta.sin();
    let w1 = ((1.0 - fraction) * theta).sin() / sin_theta;
    let w2 = (fraction * theta).sin() / sin_theta;
    vec_to_lat_lng(a_vec.scale(w1).add(b_vec.scale(w2)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ll(lat: f64, lon: f64) -> LatLng {
        LatLng { lat, lon }
    }

    #[test]
    fn closest_point_projects_onto_the_edge_interior() {
        let (matched, distance) = closest_point_on_segment(
            ll(13.7455, 100.5010),
            ll(13.7450, 100.5000),
            ll(13.7450, 100.5020),
        );
        assert!((matched.lat - 13.7450).abs() < 1e-6, "{matched:?}");
        assert!((matched.lon - 100.5010).abs() < 1e-6, "{matched:?}");
        assert!((distance - 55.3).abs() < 1.0, "{distance}");
    }

    #[test]
    fn closest_point_falls_back_to_the_nearer_endpoint() {
        let a = ll(13.7450, 100.5000);
        let b = ll(13.7450, 100.5020);
        let (matched, _) = closest_point_on_segment(ll(13.7455, 100.4990), a, b);
        assert_eq!((matched.lat, matched.lon), (a.lat, a.lon));
        let (matched, _) = closest_point_on_segment(ll(13.7455, 100.5030), a, b);
        assert_eq!((matched.lat, matched.lon), (b.lat, b.lon));
    }

    /// S2's degenerate case: for a zero-length edge `robustCrossProd` picks an
    /// arbitrary orthogonal plane and the projection lands on it, so the
    /// distance is *not* simply the distance to the point. The Thailand
    /// feed (mdb-1831) has shapes made of repeated points, and match counts
    /// only agree with the canonical validator when this is reproduced.
    #[test]
    fn zero_length_edge_uses_s2_ortho_plane() {
        let a = ll(13.74509, 100.406097);
        let stop = ll(13.745090975401045, 100.4061958193779);
        let (_, distance) = closest_point_on_segment(stop, a, a);
        let to_point = distance_meters_vec(lat_lng_to_vec(stop), lat_lng_to_vec(a));
        assert!(distance <= to_point, "{distance} vs {to_point}");
        assert!(distance > 0.0);
    }

    #[test]
    fn s2_ortho_is_a_unit_vector_orthogonal_to_its_input() {
        for v in [
            Vec3 {
                x: 1.0,
                y: 0.1,
                z: 0.1,
            },
            Vec3 {
                x: 0.1,
                y: 1.0,
                z: 0.1,
            },
            Vec3 {
                x: 0.1,
                y: 0.1,
                z: 1.0,
            },
        ] {
            let o = s2_ortho(v);
            assert!(o.dot(v).abs() < 1e-12);
            assert!((o.norm() - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn lat_lng_round_trip_matches_s2latlng() {
        let p = ll(13.758416000000002, 100.616676);
        let back = vec_to_lat_lng(lat_lng_to_vec(p));
        assert!((back.lat - p.lat).abs() < 1e-12);
        assert!((back.lon - p.lon).abs() < 1e-12);
    }

    #[test]
    fn haversine_and_angle_distances_agree_to_the_millimetre() {
        let a = ll(13.748504971, 100.406097016);
        let b = ll(13.743773392, 100.406112995);
        let h = lat_lng_distance_meters(a, b);
        let g = distance_meters_vec(lat_lng_to_vec(a), lat_lng_to_vec(b));
        assert!((h - g).abs() < 1e-3, "{h} vs {g}");
        assert!((h - 526.1).abs() < 1.0, "{h}");
    }

    /// Random numbers that are the same on every run (SplitMix64).
    struct Random(u64);

    impl Random {
        fn between(&mut self, low: f64, high: f64) -> f64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut bits = self.0;
            bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            bits ^= bits >> 31;
            low + (high - low) * (bits as f64 / u64::MAX as f64)
        }

        fn near(&mut self, point: LatLng, degrees: f64) -> LatLng {
            ll(
                point.lat + self.between(-degrees, degrees),
                point.lon + self.between(-degrees, degrees),
            )
        }

        fn anywhere(&mut self) -> LatLng {
            ll(self.between(-90.0, 90.0), self.between(-180.0, 180.0))
        }
    }

    /// Compares both searches with a look at every single segment.
    fn assert_same_as_scan(line: &[LatLng], from: LatLng) {
        let vertices: Vec<Vec3> = line.iter().copied().map(lat_lng_to_vec).collect();
        let from_vec = lat_lng_to_vec(from);
        let mut all = Vec::new();
        for (index, ends) in vertices.windows(2).enumerate() {
            let nearest = closest_point_on_segment_vec(from_vec, ends[0], ends[1]);
            let distance = distance_meters_vec(from_vec, nearest);
            if !distance.is_nan() {
                all.push(NearSegment {
                    index,
                    nearest,
                    distance,
                });
            }
        }
        let first_nearest = all.iter().copied().reduce(|best, segment| {
            if segment.distance < best.distance {
                segment
            } else {
                best
            }
        });

        let polyline = Polyline::new(vertices);
        assert_eq!(
            polyline.nearest_segment(from_vec),
            first_nearest,
            "nearest to {from:?} on {line:?}"
        );
        let distance = first_nearest.map_or(0.0, |segment| segment.distance);
        for meters in [distance, 2.0 * distance, 100.0, 400.0, 1e6, 1e8] {
            let mut expected = all.clone();
            expected.retain(|segment| segment.distance <= meters);
            assert_eq!(
                polyline
                    .segments_within(from_vec, meters)
                    .collect::<Vec<_>>(),
                expected,
                "within {meters} m of {from:?} on {line:?}"
            );
        }
    }

    /// Makes lines with as many points as fill one or more runs or miss them by
    /// one, every point by `next` from the one before, and looks at them from
    /// a point of the line, from beside the line and from anywhere.
    fn compare_with_scan(start: LatLng, next: impl Fn(&mut Random, LatLng) -> LatLng) {
        let mut random = Random(0);
        for points in [1, 2, 3, 16, 17, 18, 32, 33, 34, 100] {
            for _ in 0..10 {
                let mut line = vec![start];
                while line.len() < points {
                    let last = line[line.len() - 1];
                    line.push(next(&mut random, last));
                }
                let point = line[random.between(0.0, points as f64 - 0.5) as usize];
                for from in [
                    point,
                    random.near(point, 0.001),
                    random.near(point, 0.1),
                    random.anywhere(),
                ] {
                    assert_same_as_scan(&line, from);
                }
            }
        }
    }

    #[test]
    fn search_agrees_with_scan_at_ordinary_latitudes() {
        for start in [
            ll(0.0, 0.0),
            ll(-33.9, 151.2),
            ll(52.4, 13.1),
            ll(69.6, 18.9),
        ] {
            compare_with_scan(start, |random, last| random.near(last, 0.005));
        }
    }

    #[test]
    fn search_agrees_with_scan_around_the_poles() {
        for pole in [90.0, -90.0] {
            compare_with_scan(ll(pole, 0.0), |random, _| {
                ll(
                    pole * random.between(0.9999, 1.0),
                    random.between(-180.0, 180.0),
                )
            });
        }
    }

    #[test]
    fn search_agrees_with_scan_across_longitude_180() {
        compare_with_scan(ll(-16.8, 180.0), |random, last| {
            let mut point = random.near(last, 0.005);
            if point.lon.abs() > 180.0 {
                point.lon -= 360.0_f64.copysign(point.lon);
            }
            point
        });
    }

    #[test]
    fn search_agrees_with_scan_on_repeated_points() {
        for share in [0.5, 0.95, 1.0] {
            compare_with_scan(ll(13.7, 100.4), |random, last| {
                if random.between(0.0, 1.0) < share {
                    last
                } else {
                    random.near(last, 0.005)
                }
            });
        }
    }

    #[test]
    fn search_agrees_with_scan_on_very_long_segments() {
        for share in [0.05, 0.5, 1.0] {
            compare_with_scan(ll(52.4, 13.1), |random, last| {
                if random.between(0.0, 1.0) < share {
                    random.anywhere()
                } else {
                    random.near(last, 0.005)
                }
            });
        }
    }

    /// The first run sits around the south pole, except that its last segment
    /// joins two points north of the equator, and the shorter way between
    /// these leads over the north pole.
    #[test]
    fn run_wider_than_a_hemisphere_is_not_ruled_out() {
        let mut line = vec![ll(-89.0, 0.0); 15];
        line.extend([ll(20.0, 0.0), ll(20.0, 180.0), ll(85.0, 90.0)]);
        assert_same_as_scan(&line, ll(90.0, 0.0));

        let polyline = Polyline::new(line.into_iter().map(lat_lng_to_vec).collect());
        let over_the_pole = polyline
            .nearest_segment(lat_lng_to_vec(ll(90.0, 0.0)))
            .unwrap();
        assert_eq!(over_the_pole.index, 15);
        assert!(over_the_pole.distance < 1e-3, "{over_the_pole:?}");
    }

    #[test]
    fn points_that_are_not_numbers_hide_only_their_own_segments() {
        let mut random = Random(0);
        for bad in [0..1, 5..6, 20..22, 14..35, 0..60] {
            let mut line = vec![ll(52.4, 13.1)];
            while line.len() < 60 {
                let last = line[line.len() - 1];
                line.push(random.near(last, 0.005));
            }
            let sights = [
                line[10],
                line[21],
                line[50],
                random.anywhere(),
                ll(f64::NAN, 13.1),
            ];
            for point in &mut line[bad] {
                point.lon = f64::NAN;
            }
            for from in sights {
                assert_same_as_scan(&line, from);
            }
        }
    }

    #[test]
    fn line_without_segments_has_no_nearest_one() {
        for line in [vec![], vec![ll(52.4, 13.1)]] {
            let polyline = Polyline::new(line.into_iter().map(lat_lng_to_vec).collect());
            let from = lat_lng_to_vec(ll(52.4, 13.1));
            assert_eq!(polyline.nearest_segment(from), None);
            assert_eq!(polyline.segments_within(from, 100.0).count(), 0);
        }
    }
}

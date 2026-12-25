//! Port of the canonical validator's `S2Earth` helpers (`util/S2Earth.java`).
//!
//! Distances follow `S2Earth.getDistanceMeters(S2LatLng, S2LatLng)`: the S2
//! library's haversine (`S2LatLng.getDistance`) on a sphere of radius
//! 6,371,010 m, evaluated in the same operation order so reported distances
//! match the canonical validator bit for bit.

/// `S2Earth.getRadiusMeters()`.
pub(crate) const EARTH_RADIUS_METERS: f64 = 6_371_010.0;

/// `S1Angle.degrees`: degrees times `Math.PI / 180`.
const DEGREES_TO_RADIANS: f64 = std::f64::consts::PI / 180.0;

const ORIGIN_THRESHOLD_DEGREES: f64 = 1.0;
const POLE_LAT_THRESHOLD_DEGREES: f64 = 89.0;

/// `S2Earth.isNearOriginOrPole`: both `|lat|` and `|lon|` within 1 degree of
/// zero, or `|lat|` at least 89 degrees.
pub(crate) fn is_near_origin_or_pole(lat: f64, lon: f64) -> bool {
    (lat.abs() <= ORIGIN_THRESHOLD_DEGREES && lon.abs() <= ORIGIN_THRESHOLD_DEGREES)
        || lat.abs() >= POLE_LAT_THRESHOLD_DEGREES
}

/// `S2Earth.getDistanceMeters(S2LatLng.fromDegrees(lat1, lon1),
/// S2LatLng.fromDegrees(lat2, lon2))`.
pub fn distance_meters(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let lat1 = lat1 * DEGREES_TO_RADIANS;
    let lat2 = lat2 * DEGREES_TO_RADIANS;
    let lng1 = lon1 * DEGREES_TO_RADIANS;
    let lng2 = lon2 * DEGREES_TO_RADIANS;
    let dlat = super::java_trig::sin(0.5 * (lat2 - lat1));
    let dlng = super::java_trig::sin(0.5 * (lng2 - lng1));
    let x = dlat * dlat + dlng * dlng * super::java_trig::cos(lat1) * super::java_trig::cos(lat2);
    2.0 * libm::asin(x.min(1.0).sqrt()) * EARTH_RADIUS_METERS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_origin_or_pole_matches_canonical_bounds() {
        assert!(is_near_origin_or_pole(0.0, 0.0));
        assert!(is_near_origin_or_pole(1.0, -1.0));
        assert!(!is_near_origin_or_pole(1.0001, 0.0));
        assert!(!is_near_origin_or_pole(0.5, 1.5));
        assert!(is_near_origin_or_pole(89.0, 10.0));
        assert!(is_near_origin_or_pole(-89.5, 10.0));
        assert!(!is_near_origin_or_pole(88.999, 10.0));
    }

    #[test]
    fn distance_of_one_degree_of_latitude() {
        let expected = EARTH_RADIUS_METERS * std::f64::consts::PI / 180.0;
        let actual = distance_meters(10.0, 20.0, 11.0, 20.0);
        assert!((actual - expected).abs() < 1e-6, "{actual} vs {expected}");
        assert_eq!(distance_meters(40.0, -74.0, 40.0, -74.0), 0.0);
    }
}

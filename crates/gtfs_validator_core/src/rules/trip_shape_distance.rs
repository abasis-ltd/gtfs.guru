use super::in_order::check_in_order;
use crate::shape_lines::ShapeLines;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_TRIP_DISTANCE_EXCEEDS_SHAPE_DISTANCE: &str = "trip_distance_exceeds_shape_distance";
const CODE_TRIP_DISTANCE_EXCEEDS_SHAPE_DISTANCE_BELOW_THRESHOLD: &str =
    "trip_distance_exceeds_shape_distance_below_threshold";
const DISTANCE_THRESHOLD_METERS: f64 = 11.1;

#[derive(Debug, Default)]
pub struct TripAndShapeDistanceValidator;

impl Validator for TripAndShapeDistanceValidator {
    fn name(&self) -> &'static str {
        "trip_shape_distance"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let Some(shapes) = &feed.shapes else {
            return;
        };
        let shapes = shapes.packed();

        let mut shape_max_dist = vec![(0.0, 0.0, 0.0); shapes.lines().len()];
        for run in shapes.runs().filter(|run| run.has_distances()) {
            let Some(position) = shapes.position(run.shape_id()) else {
                continue;
            };
            let max = &mut shape_max_dist[position];
            for at in 0..run.len() {
                let dist = run.distance(at).unwrap_or(0.0);
                if dist > max.0 {
                    let (lat, lon) = run.point(at);
                    *max = (dist, lat, lon);
                }
            }
        }

        // Create a thread-safe context
        let context = ValidationContext {
            shapes,
            shape_max_dist,
        };

        check_in_order(&feed.trips.rows, notices, |trip_index, trip, notices| {
            check_trip(trip_index, trip, feed, &context, notices);
        });
    }
}

struct ValidationContext<'a> {
    shapes: &'a ShapeLines,
    /// By the position of the shape, its greatest distance with the latitude
    /// and longitude of the first point in the file that has it.
    shape_max_dist: Vec<(f64, f64, f64)>,
}

fn check_trip(
    trip_index: usize,
    trip: &gtfs_guru_model::Trip,
    feed: &GtfsFeed,
    context: &ValidationContext,
    notices: &mut NoticeContainer,
) {
    let trip_id = trip.trip_id;
    let Some(shape_id) = trip.shape_id else {
        return;
    };
    let Some(position) = context.shapes.position(shape_id) else {
        return;
    };
    let (max_shape_dist, shape_lat, shape_lon) = context.shape_max_dist[position];
    if max_shape_dist <= 0.0 {
        return;
    }

    let patterns = feed.stop_times.patterns();
    let Some(stop_times) = patterns.trip(trip_id) else {
        return;
    };
    // The rows of a trip are in stop_sequence order.
    let last_stop_time = patterns.row(stop_times, patterns.len_of(stop_times) - 1);
    let Some(stop_index) = feed.stops.last_position(last_stop_time.stop_id) else {
        return;
    };
    let stop = &feed.stops.rows[stop_index];
    let (Some(stop_lat), Some(stop_lon)) = (stop.stop_lat, stop.stop_lon) else {
        return;
    };

    let max_stop_time_dist = last_stop_time.shape_dist_traveled.unwrap_or(0.0);
    if max_stop_time_dist > max_shape_dist {
        let distance_meters = haversine_meters(shape_lat, shape_lon, stop_lat, stop_lon);
        let (code, severity, message) = if distance_meters > DISTANCE_THRESHOLD_METERS {
            (
                CODE_TRIP_DISTANCE_EXCEEDS_SHAPE_DISTANCE,
                NoticeSeverity::Error,
                "trip distance exceeds shape distance",
            )
        } else {
            (
                CODE_TRIP_DISTANCE_EXCEEDS_SHAPE_DISTANCE_BELOW_THRESHOLD,
                NoticeSeverity::Warning,
                "trip distance exceeds shape distance (below threshold)",
            )
        };
        let trip_id_value = feed.pool.resolve(trip_id);
        let shape_id_value = feed.pool.resolve(shape_id);
        let mut notice = ValidationNotice::new(code, severity, message);
        notice.insert_context_field("tripId", trip_id_value.as_str());
        // Row of the trip in trips.txt (canonical v9).
        notice.insert_context_field("csvRowNumber", feed.trips.row_number(trip_index));
        notice.insert_context_field("shapeId", shape_id_value.as_str());
        notice.insert_context_field("maxTripDistanceTraveled", max_stop_time_dist);
        notice.insert_context_field("maxShapeDistanceTraveled", max_shape_dist);
        notice.insert_context_field("geoDistanceToShape", distance_meters);
        notice.field_order = vec![
            "tripId".into(),
            "csvRowNumber".into(),
            "shapeId".into(),
            "maxTripDistanceTraveled".into(),
            "maxShapeDistanceTraveled".into(),
            "geoDistanceToShape".into(),
        ];
        notices.push(notice);
    }
}

/// `S2Earth.getDistanceMeters(S2LatLng, S2LatLng)` as the canonical validator
/// computes it (`S2LatLng.getDistance`, the haversine formula with `asin`,
/// shape point first), so the reported distance follows the same arithmetic.
fn haversine_meters(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    super::s2_earth::distance_meters(lat1, lon1, lat2, lon2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape_lines::Shapes;
    use crate::CsvTable;
    use gtfs_guru_model::{Shape, Stop, StopTime, Trip};

    #[test]
    fn detects_trip_exceeds_shape_distance_above_threshold() {
        let mut feed = GtfsFeed::default();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "shape_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                shape_id: Some(feed.pool.intern("SH1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into(), "shape_dist_traveled".into()],
            rows: vec![Shape {
                shape_id: feed.pool.intern("SH1"),
                shape_dist_traveled: Some(10.0),
                shape_pt_lat: 40.7128,
                shape_pt_lon: -74.0060,
                ..Default::default()
            }],
            row_numbers: vec![2],
        }));
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_lat".into(), "stop_lon".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("S1"),
                stop_lat: Some(40.7128),
                stop_lon: Some(-73.0060), // Far away (~100km)
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_id".into(),
                "stop_sequence".into(),
                "shape_dist_traveled".into(),
            ],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                stop_id: feed.pool.intern("S1"),
                stop_sequence: 1,
                shape_dist_traveled: Some(20.0), // Greater than shape distance
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        TripAndShapeDistanceValidator.validate(&feed, &mut notices);

        let notice = notices
            .iter()
            .find(|n| n.code == CODE_TRIP_DISTANCE_EXCEEDS_SHAPE_DISTANCE)
            .expect("notice");
        assert_eq!(
            notice.context.get("csvRowNumber"),
            Some(&serde_json::json!(2))
        );
        assert_eq!(notice.field_order[1], "csvRowNumber");
    }

    #[test]
    fn detects_trip_exceeds_shape_distance_below_threshold() {
        let mut feed = GtfsFeed::default();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "shape_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                shape_id: Some(feed.pool.intern("SH1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into(), "shape_dist_traveled".into()],
            rows: vec![Shape {
                shape_id: feed.pool.intern("SH1"),
                shape_dist_traveled: Some(10.0),
                shape_pt_lat: 40.7128,
                shape_pt_lon: -74.0060,
                ..Default::default()
            }],
            row_numbers: vec![2],
        }));
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_lat".into(), "stop_lon".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("S1"),
                stop_lat: Some(40.7128),
                stop_lon: Some(-74.0060), // Exact same location
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_id".into(),
                "stop_sequence".into(),
                "shape_dist_traveled".into(),
            ],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                stop_id: feed.pool.intern("S1"),
                stop_sequence: 1,
                shape_dist_traveled: Some(20.0), // Greater than shape distance
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        TripAndShapeDistanceValidator.validate(&feed, &mut notices);

        assert!(notices
            .iter()
            .any(|n| n.code == CODE_TRIP_DISTANCE_EXCEEDS_SHAPE_DISTANCE_BELOW_THRESHOLD));
    }

    #[test]
    fn compares_the_last_stop_with_the_first_of_the_farthest_points() {
        let mut feed = GtfsFeed::default();
        let point = |shape_pt_sequence, shape_pt_lat, shape_dist_traveled| Shape {
            shape_id: feed.pool.intern("SH1"),
            shape_pt_sequence,
            shape_pt_lat,
            shape_dist_traveled,
            ..Default::default()
        };
        feed.shapes = Some(Shapes::from(CsvTable {
            rows: vec![
                point(3, 1.0, Some(10.0)),
                point(1, 2.0, Some(10.0)),
                point(2, 3.0, Some(5.0)),
                point(4, 4.0, None),
            ],
            ..Default::default()
        }));
        let stop = |stop_id, stop_lat| Stop {
            stop_id: feed.pool.intern(stop_id),
            stop_lat: Some(stop_lat),
            stop_lon: Some(0.0),
            ..Default::default()
        };
        // The last row of a repeated stop_id counts.
        feed.stops = CsvTable {
            rows: vec![stop("S1", 5.0), stop("S2", 6.0), stop("S1", 1.0)],
            ..Default::default()
        }
        .into();
        let stop_time = |stop_id, stop_sequence, distance| StopTime {
            trip_id: feed.pool.intern("T1"),
            stop_id: feed.pool.intern(stop_id),
            stop_sequence,
            shape_dist_traveled: Some(distance),
            ..Default::default()
        };
        feed.stop_times = CsvTable {
            rows: vec![stop_time("S1", 9, 20.0), stop_time("S2", 1, 30.0)],
            ..Default::default()
        }
        .into();
        let trip = |trip_id| Trip {
            trip_id: feed.pool.intern(trip_id),
            shape_id: Some(feed.pool.intern("SH1")),
            ..Default::default()
        };
        feed.trips = CsvTable {
            headers: Vec::new(),
            rows: ["T2", "T1", "", "T1"].map(trip).into(),
            row_numbers: vec![2, 3, 4, 5],
        }
        .into();

        let mut notices = NoticeContainer::new();
        TripAndShapeDistanceValidator.validate(&feed, &mut notices);

        let field = |name: &str| -> Vec<_> {
            let notices = notices.iter();
            notices.map(|notice| notice.context[name].clone()).collect()
        };
        assert_eq!(field("csvRowNumber"), [3, 5]);
        assert_eq!(field("maxTripDistanceTraveled"), [20.0, 20.0]);
        assert_eq!(field("maxShapeDistanceTraveled"), [10.0, 10.0]);
        assert_eq!(field("geoDistanceToShape"), [0.0, 0.0]);
    }

    #[test]
    fn passes_valid_trip_shape_distance() {
        let mut feed = GtfsFeed::default();
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "shape_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                shape_id: Some(feed.pool.intern("SH1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into(), "shape_dist_traveled".into()],
            rows: vec![Shape {
                shape_id: feed.pool.intern("SH1"),
                shape_dist_traveled: Some(20.0),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }));
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_lat".into(), "stop_lon".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("S1"),
                stop_lat: Some(40.7128),
                stop_lon: Some(-74.0060),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_id".into(),
                "stop_sequence".into(),
                "shape_dist_traveled".into(),
            ],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                stop_id: feed.pool.intern("S1"),
                stop_sequence: 1,
                shape_dist_traveled: Some(10.0), // Less than shape distance
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        TripAndShapeDistanceValidator.validate(&feed, &mut notices);

        assert!(notices.is_empty());
    }
}

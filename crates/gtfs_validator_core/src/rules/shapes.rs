use super::s2_earth;
use crate::shape_lines::ShapeLine;
use crate::{
    feed::SHAPES_FILE, validation_context::thorough_mode_enabled, GtfsFeed, NoticeContainer,
    NoticeGeometry, NoticeGeometryPoint, NoticeSeverity, ValidationNotice, Validator,
};

const CODE_DECREASING_SHAPE_DISTANCE: &str = "decreasing_shape_distance";
const CODE_EQUAL_SHAPE_DISTANCE_SAME_COORDS: &str = "equal_shape_distance_same_coordinates";
const CODE_EQUAL_SHAPE_DISTANCE_DIFF_COORDS: &str = "equal_shape_distance_diff_coordinates";
const CODE_EQUAL_SHAPE_DISTANCE_DIFF_COORDS_BELOW_THRESHOLD: &str =
    "equal_shape_distance_diff_coordinates_distance_below_threshold";
const CODE_LARGE_SHAPE_SEGMENT: &str = "large_shape_segment";
const LARGE_SEGMENT_METERS: f64 = 30_000.0;
const DISTANCE_THRESHOLD_METERS: f64 = 1.11;

#[derive(Debug, Default)]
pub struct ShapeIncreasingDistanceValidator;

impl Validator for ShapeIncreasingDistanceValidator {
    fn name(&self) -> &'static str {
        "shape_increasing_distance"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if let Some(shapes) = &feed.shapes {
            let mut lines: Vec<ShapeLine> = shapes.packed().lines().collect();
            lines.sort_by_cached_key(|line| feed.pool.resolve(line.shape_id()));

            let check_jumps = thorough_mode_enabled() && !feed.table_has_errors(SHAPES_FILE);
            for line in &lines {
                if check_jumps {
                    report_large_segment(line, feed, notices);
                }
                if !line.has_distances() {
                    continue;
                }
                for at in 1..line.len() {
                    let (Some(prev_dist), Some(curr_dist)) =
                        (line.distance(at - 1), line.distance(at))
                    else {
                        continue;
                    };

                    if prev_dist > curr_dist {
                        notices.push(shape_notice(
                            CODE_DECREASING_SHAPE_DISTANCE,
                            NoticeSeverity::Error,
                            "shape_dist_traveled decreases within shape_id",
                            line,
                            at,
                            None,
                            feed,
                        ));
                        continue;
                    }

                    if prev_dist != curr_dist {
                        continue;
                    }

                    let (prev, curr) = (line.point(at - 1), line.point(at));
                    if prev == curr {
                        notices.push(shape_notice(
                            CODE_EQUAL_SHAPE_DISTANCE_SAME_COORDS,
                            NoticeSeverity::Warning,
                            "equal shape_dist_traveled with identical coordinates",
                            line,
                            at,
                            None,
                            feed,
                        ));
                        continue;
                    }

                    let distance = haversine_meters(prev.0, prev.1, curr.0, curr.1);
                    if distance >= DISTANCE_THRESHOLD_METERS {
                        notices.push(shape_notice(
                            CODE_EQUAL_SHAPE_DISTANCE_DIFF_COORDS,
                            NoticeSeverity::Error,
                            "equal shape_dist_traveled with different coordinates",
                            line,
                            at,
                            Some(distance),
                            feed,
                        ));
                    } else if distance > 0.0 {
                        notices.push(shape_notice(
                            CODE_EQUAL_SHAPE_DISTANCE_DIFF_COORDS_BELOW_THRESHOLD,
                            NoticeSeverity::Warning,
                            "equal shape_dist_traveled with different coordinates (below threshold)",
                            line,
                            at,
                            Some(distance),
                            feed,
                        ));
                    }
                }
            }
        }
    }
}

/// Keep one actionable example per shape while counting all long segments.
fn report_large_segment(line: &ShapeLine, feed: &GtfsFeed, notices: &mut NoticeContainer) {
    if !line.grows() {
        // Duplicate sequence numbers leave the shape ordering ambiguous.
        return;
    }
    let coords_valid =
        |(lat, lon): (f64, f64)| (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon);
    let mut longest = None;
    let mut max_distance = LARGE_SEGMENT_METERS;
    let mut segment_count = 0usize;
    let mut curr = line.point(0);
    for at in 1..line.len() {
        let prev = std::mem::replace(&mut curr, line.point(at));
        if !coords_valid(prev) || !coords_valid(curr) {
            continue;
        }
        // Walking along a meridian and parallel bounds the great-circle distance above.
        let degrees = (curr.0 - prev.0).abs() + (curr.1 - prev.1).abs();
        if degrees.to_radians() * s2_earth::EARTH_RADIUS_METERS <= LARGE_SEGMENT_METERS {
            continue;
        }
        let distance = s2_earth::distance_meters(prev.0, prev.1, curr.0, curr.1);
        if distance > LARGE_SEGMENT_METERS {
            segment_count += 1;
            if distance > max_distance {
                max_distance = distance;
                longest = Some((at, prev, curr));
            }
        }
    }
    let Some((at, prev, curr)) = longest else {
        return;
    };
    let mut notice = ValidationNotice::new(
        CODE_LARGE_SHAPE_SEGMENT,
        NoticeSeverity::Warning,
        "Consecutive shape points are more than 30 km apart",
    )
    .with_location(SHAPES_FILE, "shape_pt_sequence", line.row_number(at))
    .with_geometry(NoticeGeometry::Line {
        points: vec![
            NoticeGeometryPoint::new(prev.0, prev.1),
            NoticeGeometryPoint::new(curr.0, curr.1),
        ],
    });
    notice.insert_context_field("shapeId", feed.pool.resolve(line.shape_id()).as_str());
    notice.insert_context_field("prevCsvRowNumber", line.row_number(at - 1));
    notice.insert_context_field("prevShapePtSequence", line.sequence(at - 1));
    notice.insert_context_field("shapePtSequence", line.sequence(at));
    notice.insert_context_field("distanceMeters", max_distance);
    notice.insert_context_field("segmentCount", segment_count);
    if let (Some(start), Some(end)) = (line.distance(at - 1), line.distance(at)) {
        notice.insert_context_field("prevShapeDistTraveled", start);
        notice.insert_context_field("shapeDistTraveled", end);
    }
    notices.push(notice);
}

/// A notice about the point `at` and the one before it.
fn shape_notice(
    code: &str,
    severity: NoticeSeverity,
    message: &str,
    line: &ShapeLine,
    at: usize,
    distance: Option<f64>,
    feed: &GtfsFeed,
) -> ValidationNotice {
    let shape_id_value = feed.pool.resolve(line.shape_id());
    let mut notice = ValidationNotice::new(code, severity, message);
    notice.insert_context_field("csvRowNumber", line.row_number(at));
    notice.insert_context_field("prevCsvRowNumber", line.row_number(at - 1));
    notice.insert_context_field("prevShapeDistTraveled", line.distance(at - 1));
    notice.insert_context_field("prevShapePtSequence", line.sequence(at - 1));
    notice.insert_context_field("shapeDistTraveled", line.distance(at));
    notice.insert_context_field("shapeId", shape_id_value.as_str());
    notice.insert_context_field("shapePtSequence", line.sequence(at));
    if let Some(distance) = distance {
        notice.insert_context_field("actualDistanceBetweenShapePoints", distance);
        notice.field_order = vec![
            "actualDistanceBetweenShapePoints".into(),
            "csvRowNumber".into(),
            "prevCsvRowNumber".into(),
            "prevShapeDistTraveled".into(),
            "prevShapePtSequence".into(),
            "shapeDistTraveled".into(),
            "shapeId".into(),
            "shapePtSequence".into(),
        ];
    } else {
        notice.field_order = vec![
            "csvRowNumber".into(),
            "prevCsvRowNumber".into(),
            "prevShapeDistTraveled".into(),
            "prevShapePtSequence".into(),
            "shapeDistTraveled".into(),
            "shapeId".into(),
            "shapePtSequence".into(),
        ];
    }
    notice
}

fn haversine_meters(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    // S2Earth's radius, matching the canonical validator's measurements.
    let radius_meters = 6_371_010.0;
    let lat1_rad = lat1.to_radians();
    let lat2_rad = lat2.to_radians();
    let delta_lat = (lat2 - lat1).to_radians();
    let delta_lon = (lon2 - lon1).to_radians();

    let a = (delta_lat / 2.0).sin().powi(2)
        + lat1_rad.cos() * lat2_rad.cos() * (delta_lon / 2.0).sin().powi(2);
    let c = 2.0 * a.sqrt().atan2((1.0 - a).sqrt());
    radius_meters * c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape_lines::Shapes;
    use crate::CsvTable;
    use gtfs_guru_model::Shape;

    fn report(points: Vec<Shape>, feed: &GtfsFeed) -> NoticeContainer {
        let shapes = Shapes::from(CsvTable {
            rows: points,
            ..Default::default()
        });
        let mut notices = NoticeContainer::new();
        report_large_segment(&shapes.packed().line(0), feed, &mut notices);
        notices
    }

    #[test]
    fn short_dateline_crossings_invalid_points_and_ambiguous_order_do_not_emit_jumps() {
        let feed = GtfsFeed::default();
        let shape_id = feed.pool.intern("S1");
        for coords in [
            vec![(1, 179.99), (3, -179.99)],
            vec![(1, 0.0), (2, f64::NAN), (3, 5.0)],
            vec![(1, 0.0), (2, 5.0), (2, 2.0)],
        ] {
            let points: Vec<_> = coords
                .into_iter()
                .map(|(seq, lon)| Shape {
                    shape_id,
                    shape_pt_lat: 20.0,
                    shape_pt_lon: lon,
                    shape_pt_sequence: seq,
                    ..Shape::default()
                })
                .collect();
            assert!(report(points, &feed).is_empty());
        }
    }

    #[test]
    fn jump_threshold_is_in_meters_and_independent_of_feed_distance_units() {
        let feed = GtfsFeed::default();
        let shape_id = feed.pool.intern("S1");
        for (meters, expected) in [(29_999.0, 0), (30_001.0, 1)] {
            let from = Shape {
                shape_id,
                shape_pt_lat: 20.0,
                shape_pt_sequence: 1,
                shape_dist_traveled: Some(0.0),
                ..Shape::default()
            };
            let to = Shape {
                shape_id,
                shape_pt_lat: 20.0 + (meters / s2_earth::EARTH_RADIUS_METERS).to_degrees(),
                shape_pt_sequence: 4,
                shape_dist_traveled: Some(meters / 1000.0),
                ..Shape::default()
            };
            let notices = report(vec![from, to], &feed);
            assert_eq!(notices.len(), expected);
            if expected == 1 {
                let notice = notices.iter().next().unwrap();
                assert_eq!(notice.context["shapeDistTraveled"], meters / 1000.0);
            }
        }
    }

    #[test]
    fn detects_decreasing_shape_distance() {
        let mut feed = GtfsFeed::default();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into()],
            rows: vec![
                Shape {
                    shape_id: feed.pool.intern("S1"),
                    shape_pt_lat: 40.0,
                    shape_pt_lon: -74.0,
                    shape_pt_sequence: 1,
                    shape_dist_traveled: Some(100.0),
                },
                Shape {
                    shape_id: feed.pool.intern("S1"),
                    shape_pt_lat: 40.01,
                    shape_pt_lon: -74.01,
                    shape_pt_sequence: 2,
                    shape_dist_traveled: Some(50.0),
                },
            ],
            row_numbers: vec![2, 3],
        }));

        let mut notices = NoticeContainer::new();
        ShapeIncreasingDistanceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices.iter().next().unwrap().code,
            CODE_DECREASING_SHAPE_DISTANCE
        );
    }

    #[test]
    fn compares_neighbours_by_sequence_wherever_their_rows_are() {
        let mut feed = GtfsFeed::default();
        let point = |(shape_id, shape_pt_sequence, shape_dist_traveled)| Shape {
            shape_id: feed.pool.intern(shape_id),
            shape_pt_sequence,
            shape_dist_traveled,
            ..Default::default()
        };
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: Vec::new(),
            rows: vec![
                point(("B", 3, Some(1.0))),
                point(("A", 2, Some(5.0))),
                point(("B", 1, Some(7.0))),
                point(("A", 1, Some(9.0))),
                point(("A", 4, Some(2.0))),
                point(("A", 3, None)),
            ],
            row_numbers: vec![2, 3, 4, 5, 6, 7],
        }));

        let mut notices = NoticeContainer::new();
        ShapeIncreasingDistanceValidator.validate(&feed, &mut notices);

        let rows: Vec<_> = notices
            .iter()
            .map(|notice| {
                assert_eq!(notice.code, CODE_DECREASING_SHAPE_DISTANCE);
                let field = |name: &str| notice.context[name].clone();
                (
                    field("shapeId"),
                    field("prevCsvRowNumber"),
                    field("csvRowNumber"),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("A".into(), 5.into(), 3.into()),
                ("B".into(), 4.into(), 2.into())
            ]
        );
    }

    #[test]
    fn detects_equal_distance_same_coords() {
        let mut feed = GtfsFeed::default();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into()],
            rows: vec![
                Shape {
                    shape_id: feed.pool.intern("S1"),
                    shape_pt_lat: 40.0,
                    shape_pt_lon: -74.0,
                    shape_pt_sequence: 1,
                    shape_dist_traveled: Some(100.0),
                },
                Shape {
                    shape_id: feed.pool.intern("S1"),
                    shape_pt_lat: 40.0,
                    shape_pt_lon: -74.0,
                    shape_pt_sequence: 2,
                    shape_dist_traveled: Some(100.0),
                },
            ],
            row_numbers: vec![2, 3],
        }));

        let mut notices = NoticeContainer::new();
        ShapeIncreasingDistanceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices.iter().next().unwrap().code,
            CODE_EQUAL_SHAPE_DISTANCE_SAME_COORDS
        );
    }

    #[test]
    fn passes_with_increasing_distance() {
        let mut feed = GtfsFeed::default();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into()],
            rows: vec![
                Shape {
                    shape_id: feed.pool.intern("S1"),
                    shape_pt_lat: 40.0,
                    shape_pt_lon: -74.0,
                    shape_pt_sequence: 1,
                    shape_dist_traveled: Some(0.0),
                },
                Shape {
                    shape_id: feed.pool.intern("S1"),
                    shape_pt_lat: 40.01,
                    shape_pt_lon: -74.01,
                    shape_pt_sequence: 2,
                    shape_dist_traveled: Some(100.0),
                },
            ],
            row_numbers: vec![2, 3],
        }));

        let mut notices = NoticeContainer::new();
        ShapeIncreasingDistanceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn passes_without_shape_dist_traveled() {
        let mut feed = GtfsFeed::default();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into()],
            rows: vec![
                Shape {
                    shape_id: feed.pool.intern("S1"),
                    shape_pt_lat: 40.0,
                    shape_pt_lon: -74.0,
                    shape_pt_sequence: 1,
                    shape_dist_traveled: None,
                },
                Shape {
                    shape_id: feed.pool.intern("S1"),
                    shape_pt_lat: 40.01,
                    shape_pt_lon: -74.01,
                    shape_pt_sequence: 2,
                    shape_dist_traveled: None,
                },
            ],
            row_numbers: vec![2, 3],
        }));

        let mut notices = NoticeContainer::new();
        ShapeIncreasingDistanceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }
}

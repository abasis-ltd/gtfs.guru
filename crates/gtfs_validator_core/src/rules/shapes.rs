use std::collections::HashMap;

use super::s2_earth;
use crate::{
    feed::SHAPES_FILE, validation_context::thorough_mode_enabled, GtfsFeed, NoticeContainer,
    NoticeGeometry, NoticeGeometryPoint, NoticeSeverity, ValidationNotice, Validator,
};
use gtfs_guru_model::Shape;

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
            let mut by_shape: HashMap<
                gtfs_guru_model::StringId,
                Vec<(u64, &gtfs_guru_model::Shape)>,
            > = HashMap::new();
            for (index, shape) in shapes.rows.iter().enumerate() {
                let row_number = shapes.row_number(index);
                let shape_id = shape.shape_id;
                if shape_id.0 == 0 {
                    continue;
                }
                by_shape
                    .entry(shape_id)
                    .or_default()
                    .push((row_number, shape));
            }
            for shape_points in by_shape.values_mut() {
                shape_points.sort_by_key(|(_, shape)| shape.shape_pt_sequence);
            }

            let mut groups: Vec<_> = by_shape.into_iter().collect();
            groups.sort_by(|(left_id, left_points), (right_id, right_points)| {
                feed.pool
                    .resolve(*left_id)
                    .cmp(&feed.pool.resolve(*right_id))
                    .then_with(|| {
                        left_points
                            .first()
                            .map(|(row, _)| *row)
                            .cmp(&right_points.first().map(|(row, _)| *row))
                    })
            });

            let check_jumps = thorough_mode_enabled() && !feed.table_has_errors(SHAPES_FILE);
            for (_, shape_points) in groups {
                if check_jumps {
                    report_large_segment(&shape_points, feed, notices);
                }
                for window in shape_points.windows(2) {
                    let (prev_row, prev) = window[0];
                    let (curr_row, curr) = window[1];
                    let (Some(prev_dist), Some(curr_dist)) =
                        (prev.shape_dist_traveled, curr.shape_dist_traveled)
                    else {
                        continue;
                    };

                    if prev_dist > curr_dist {
                        notices.push(shape_notice(
                            CODE_DECREASING_SHAPE_DISTANCE,
                            NoticeSeverity::Error,
                            "shape_dist_traveled decreases within shape_id",
                            prev_row,
                            prev,
                            curr_row,
                            curr,
                            prev_dist,
                            curr_dist,
                            None,
                            feed,
                        ));
                        continue;
                    }

                    if prev_dist != curr_dist {
                        continue;
                    }

                    if prev.shape_pt_lat == curr.shape_pt_lat
                        && prev.shape_pt_lon == curr.shape_pt_lon
                    {
                        notices.push(shape_notice(
                            CODE_EQUAL_SHAPE_DISTANCE_SAME_COORDS,
                            NoticeSeverity::Warning,
                            "equal shape_dist_traveled with identical coordinates",
                            prev_row,
                            prev,
                            curr_row,
                            curr,
                            prev_dist,
                            curr_dist,
                            None,
                            feed,
                        ));
                        continue;
                    }

                    let distance = haversine_meters(
                        prev.shape_pt_lat,
                        prev.shape_pt_lon,
                        curr.shape_pt_lat,
                        curr.shape_pt_lon,
                    );
                    if distance >= DISTANCE_THRESHOLD_METERS {
                        notices.push(shape_notice(
                            CODE_EQUAL_SHAPE_DISTANCE_DIFF_COORDS,
                            NoticeSeverity::Error,
                            "equal shape_dist_traveled with different coordinates",
                            prev_row,
                            prev,
                            curr_row,
                            curr,
                            prev_dist,
                            curr_dist,
                            Some(distance),
                            feed,
                        ));
                    } else if distance > 0.0 {
                        notices.push(shape_notice(
                            CODE_EQUAL_SHAPE_DISTANCE_DIFF_COORDS_BELOW_THRESHOLD,
                            NoticeSeverity::Warning,
                            "equal shape_dist_traveled with different coordinates (below threshold)",
                            prev_row,
                            prev,
                            curr_row,
                            curr,
                            prev_dist,
                            curr_dist,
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
fn report_large_segment(points: &[(u64, &Shape)], feed: &GtfsFeed, notices: &mut NoticeContainer) {
    let coords_valid = |p: &Shape| {
        (-90.0..=90.0).contains(&p.shape_pt_lat) && (-180.0..=180.0).contains(&p.shape_pt_lon)
    };
    let mut longest = None;
    let mut max_distance = LARGE_SEGMENT_METERS;
    let mut segment_count = 0usize;
    for pair in points.windows(2) {
        let ((prev_row, prev), (row, curr)) = (pair[0], pair[1]);
        if prev.shape_pt_sequence == curr.shape_pt_sequence {
            // Duplicate sequence numbers leave the shape ordering ambiguous.
            return;
        }
        if !coords_valid(prev) || !coords_valid(curr) {
            continue;
        }
        // Walking along a meridian and parallel bounds the great-circle distance above.
        let degrees = (curr.shape_pt_lat - prev.shape_pt_lat).abs()
            + (curr.shape_pt_lon - prev.shape_pt_lon).abs();
        if degrees.to_radians() * s2_earth::EARTH_RADIUS_METERS <= LARGE_SEGMENT_METERS {
            continue;
        }
        let distance = s2_earth::distance_meters(
            prev.shape_pt_lat,
            prev.shape_pt_lon,
            curr.shape_pt_lat,
            curr.shape_pt_lon,
        );
        if distance > LARGE_SEGMENT_METERS {
            segment_count += 1;
            if distance > max_distance {
                max_distance = distance;
                longest = Some((prev_row, prev, row, curr));
            }
        }
    }
    let Some((prev_row, prev, row, curr)) = longest else {
        return;
    };
    let mut notice = ValidationNotice::new(
        CODE_LARGE_SHAPE_SEGMENT,
        NoticeSeverity::Warning,
        "Consecutive shape points are more than 30 km apart",
    )
    .with_location(SHAPES_FILE, "shape_pt_sequence", row)
    .with_geometry(NoticeGeometry::Line {
        points: vec![
            NoticeGeometryPoint::new(prev.shape_pt_lat, prev.shape_pt_lon),
            NoticeGeometryPoint::new(curr.shape_pt_lat, curr.shape_pt_lon),
        ],
    });
    notice.insert_context_field("shapeId", feed.pool.resolve(curr.shape_id).as_str());
    notice.insert_context_field("prevCsvRowNumber", prev_row);
    notice.insert_context_field("prevShapePtSequence", prev.shape_pt_sequence);
    notice.insert_context_field("shapePtSequence", curr.shape_pt_sequence);
    notice.insert_context_field("distanceMeters", max_distance);
    notice.insert_context_field("segmentCount", segment_count);
    if let (Some(start), Some(end)) = (prev.shape_dist_traveled, curr.shape_dist_traveled) {
        notice.insert_context_field("prevShapeDistTraveled", start);
        notice.insert_context_field("shapeDistTraveled", end);
    }
    notices.push(notice);
}

fn shape_notice(
    code: &str,
    severity: NoticeSeverity,
    message: &str,
    prev_row: u64,
    prev: &gtfs_guru_model::Shape,
    row_number: u64,
    curr: &gtfs_guru_model::Shape,
    prev_dist: f64,
    curr_dist: f64,
    distance: Option<f64>,
    feed: &GtfsFeed,
) -> ValidationNotice {
    let shape_id_value = feed.pool.resolve(curr.shape_id);
    let mut notice = ValidationNotice::new(code, severity, message);
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("prevCsvRowNumber", prev_row);
    notice.insert_context_field("prevShapeDistTraveled", prev_dist);
    notice.insert_context_field("prevShapePtSequence", prev.shape_pt_sequence);
    notice.insert_context_field("shapeDistTraveled", curr_dist);
    notice.insert_context_field("shapeId", shape_id_value.as_str());
    notice.insert_context_field("shapePtSequence", curr.shape_pt_sequence);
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

    #[test]
    fn short_dateline_crossings_invalid_points_and_ambiguous_order_do_not_emit_jumps() {
        let feed = GtfsFeed::default();
        for coords in [
            vec![(1, 179.99), (3, -179.99)],
            vec![(1, 0.0), (2, f64::NAN), (3, 5.0)],
            vec![(1, 0.0), (2, 5.0), (2, 2.0)],
        ] {
            let points: Vec<_> = coords
                .into_iter()
                .map(|(seq, lon)| Shape {
                    shape_pt_lat: 20.0,
                    shape_pt_lon: lon,
                    shape_pt_sequence: seq,
                    ..Shape::default()
                })
                .collect();
            let rows: Vec<_> = points
                .iter()
                .enumerate()
                .map(|(i, p)| (i as u64 + 2, p))
                .collect();
            let mut notices = NoticeContainer::new();
            report_large_segment(&rows, &feed, &mut notices);
            assert!(notices.is_empty());
        }
    }

    #[test]
    fn jump_threshold_is_in_meters_and_independent_of_feed_distance_units() {
        let feed = GtfsFeed::default();
        for (meters, expected) in [(29_999.0, 0), (30_001.0, 1)] {
            let from = Shape {
                shape_pt_lat: 20.0,
                shape_pt_sequence: 1,
                shape_dist_traveled: Some(0.0),
                ..Shape::default()
            };
            let to = Shape {
                shape_pt_lat: 20.0 + (meters / s2_earth::EARTH_RADIUS_METERS).to_degrees(),
                shape_pt_sequence: 4,
                shape_dist_traveled: Some(meters / 1000.0),
                ..Shape::default()
            };
            let mut notices = NoticeContainer::new();
            report_large_segment(&[(2, &from), (3, &to)], &feed, &mut notices);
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

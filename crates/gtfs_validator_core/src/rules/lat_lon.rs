use crate::feed::{SHAPES_FILE, STOPS_FILE};
use crate::{
    GtfsFeed, NoticeContainer, NoticeGeometry, NoticeGeometryPoint, NoticeSeverity, StringPool,
    ValidationNotice, Validator,
};
use gtfs_guru_model::StringId;

const CODE_POINT_NEAR_ORIGIN: &str = "point_near_origin";
const CODE_POINT_NEAR_POLE: &str = "point_near_pole";
const LATITUDE_FIELD_TYPE: &str = "latitude within [-90, 90]";
const LONGITUDE_FIELD_TYPE: &str = "longitude within [-180, 180]";

#[derive(Debug, Default)]
pub struct StopLatLonValidator;

impl Validator for StopLatLonValidator {
    fn name(&self) -> &'static str {
        "stop_lat_lon"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(STOPS_FILE) {
            return;
        }
        for (index, stop) in feed.stops.rows.iter().enumerate() {
            let row_number = feed.stops.row_number(index);
            if let (Some(lat), Some(lon)) = (stop.stop_lat, stop.stop_lon) {
                check_point(
                    notices,
                    "stops.txt",
                    "stop_lat",
                    "stop_lon",
                    lat,
                    lon,
                    row_number,
                    Some((&feed.pool, stop.stop_id)),
                );
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct ShapeLatLonValidator;

impl Validator for ShapeLatLonValidator {
    fn name(&self) -> &'static str {
        "shape_lat_lon"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(SHAPES_FILE) {
            return;
        }
        if let Some(shapes) = &feed.shapes {
            for run in shapes.packed().runs() {
                for (at, (lat, lon)) in run.points().enumerate() {
                    check_point(
                        notices,
                        "shapes.txt",
                        "shape_pt_lat",
                        "shape_pt_lon",
                        lat,
                        lon,
                        run.row_number(at),
                        None,
                    );
                }
            }
        }
    }
}

const CODE_NUMBER_OUT_OF_RANGE: &str = "number_out_of_range";

// Inlined, as a call for every point of shapes.txt takes longer than the
// checks, and hardly any point has something to report.
#[inline(always)]
fn check_point(
    notices: &mut NoticeContainer,
    file: &str,
    lat_field: &str,
    lon_field: &str,
    lat: f64,
    lon: f64,
    row_number: u64,
    entity_id: Option<(&StringPool, StringId)>,
) {
    if !(-90.0..=90.0).contains(&lat) {
        notices.push_with(CODE_NUMBER_OUT_OF_RANGE, NoticeSeverity::Error, || {
            let mut notice = ValidationNotice::new(
                CODE_NUMBER_OUT_OF_RANGE,
                NoticeSeverity::Error,
                "latitude out of range [-90, 90]",
            );
            notice.insert_context_field("filename", file);
            notice.insert_context_field("csvRowNumber", row_number);
            notice.insert_context_field("fieldName", lat_field);
            notice.insert_context_field("fieldValue", lat);
            notice.insert_context_field("fieldType", LATITUDE_FIELD_TYPE);
            if let Some((pool, id)) = entity_id {
                notice.insert_context_field("entityId", pool.resolve(id));
            }
            notice.field_order = vec![
                "csvRowNumber".into(),
                "entityId".into(),
                "fieldName".into(),
                "fieldType".into(),
                "fieldValue".into(),
                "filename".into(),
            ];
            notice
        });
    }

    if !(-180.0..=180.0).contains(&lon) {
        notices.push_with(CODE_NUMBER_OUT_OF_RANGE, NoticeSeverity::Error, || {
            let mut notice = ValidationNotice::new(
                CODE_NUMBER_OUT_OF_RANGE,
                NoticeSeverity::Error,
                "longitude out of range [-180, 180]",
            );
            notice.insert_context_field("filename", file);
            notice.insert_context_field("csvRowNumber", row_number);
            notice.insert_context_field("fieldName", lon_field);
            notice.insert_context_field("fieldValue", lon);
            notice.insert_context_field("fieldType", LONGITUDE_FIELD_TYPE);
            if let Some((pool, id)) = entity_id {
                notice.insert_context_field("entityId", pool.resolve(id));
            }
            notice.field_order = vec![
                "csvRowNumber".into(),
                "entityId".into(),
                "fieldName".into(),
                "fieldType".into(),
                "fieldValue".into(),
                "filename".into(),
            ];
            notice
        });
    }

    if lat.abs() <= 1.0 && lon.abs() <= 1.0 {
        notices.push_with(CODE_POINT_NEAR_ORIGIN, NoticeSeverity::Error, || {
            let mut notice = ValidationNotice::new(
                CODE_POINT_NEAR_ORIGIN,
                NoticeSeverity::Error,
                "point near origin",
            );
            notice.insert_context_field("filename", file);
            notice.insert_context_field("csvRowNumber", row_number);
            if let Some((pool, id)) = entity_id {
                notice.insert_context_field("entityId", pool.resolve(id));
            }
            notice.insert_context_field("latFieldName", lat_field);
            notice.insert_context_field("latFieldValue", lat);
            notice.insert_context_field("lonFieldName", lon_field);
            notice.insert_context_field("lonFieldValue", lon);
            notice.geometry = Some(NoticeGeometry::Point {
                point: NoticeGeometryPoint::new(lat, lon),
            });
            notice.field_order = vec![
                "csvRowNumber".into(),
                "entityId".into(),
                "featureIndex".into(),
                "filename".into(),
                "latFieldName".into(),
                "latFieldValue".into(),
                "lonFieldName".into(),
                "lonFieldValue".into(),
            ];
            notice
        });
    }

    if lat.abs() >= 89.0 {
        notices.push_with(CODE_POINT_NEAR_POLE, NoticeSeverity::Error, || {
            let mut notice = ValidationNotice::new(
                CODE_POINT_NEAR_POLE,
                NoticeSeverity::Error,
                "point near pole",
            );
            notice.insert_context_field("filename", file);
            notice.insert_context_field("csvRowNumber", row_number);
            if let Some((pool, id)) = entity_id {
                notice.insert_context_field("entityId", pool.resolve(id));
            }
            notice.insert_context_field("latFieldName", lat_field);
            notice.insert_context_field("latFieldValue", lat);
            notice.insert_context_field("lonFieldName", lon_field);
            notice.insert_context_field("lonFieldValue", lon);
            notice.field_order = vec![
                "csvRowNumber".into(),
                "entityId".into(),
                "featureIndex".into(),
                "filename".into(),
                "latFieldName".into(),
                "latFieldValue".into(),
                "lonFieldName".into(),
                "lonFieldValue".into(),
            ];
            notice
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;

    #[test]
    fn test_stop_lat_lon_out_of_range() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec![],
            rows: vec![gtfs_guru_model::Stop {
                stop_id: feed.pool.intern("S1"),
                stop_lat: Some(95.0),  // Too high
                stop_lon: Some(200.0), // Too high
                ..Default::default()
            }],
            row_numbers: vec![1],
        }
        .into();

        let mut notices = NoticeContainer::new();
        StopLatLonValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 3);
        let mut codes: Vec<_> = notices.iter().map(|n| n.code.as_str()).collect();
        codes.sort();
        assert_eq!(
            codes,
            vec![
                "number_out_of_range",
                "number_out_of_range",
                "point_near_pole"
            ]
        );
    }

    #[test]
    fn shape_points_are_checked_in_the_order_of_the_file() {
        let mut feed = GtfsFeed::default();
        let point = |(shape_id, shape_pt_sequence, shape_pt_lon)| gtfs_guru_model::Shape {
            shape_id: feed.pool.intern(shape_id),
            shape_pt_sequence,
            shape_pt_lat: 10.0,
            shape_pt_lon,
            ..Default::default()
        };
        feed.shapes = Some(
            CsvTable {
                headers: vec![],
                rows: vec![
                    point(("A", 2, 181.0)),
                    point(("A", 1, 182.0)),
                    point(("", 1, 183.0)),
                    point(("A", 3, 10.0)),
                    point(("B", 1, 184.0)),
                ],
                row_numbers: vec![2, 3, 4, 5, 7],
            }
            .into(),
        );

        let mut notices = NoticeContainer::new();
        ShapeLatLonValidator.validate(&feed, &mut notices);

        let field = |name: &str| -> Vec<_> {
            let notices = notices.iter();
            notices.map(|notice| notice.context[name].clone()).collect()
        };
        assert_eq!(field("csvRowNumber"), [2, 3, 4, 7]);
        assert_eq!(field("fieldValue"), [181.0, 182.0, 183.0, 184.0]);
    }

    #[test]
    fn test_stop_lat_lon_near_origin() {
        let _guard = crate::validation_context::set_thorough_mode_enabled(true);
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec![],
            rows: vec![gtfs_guru_model::Stop {
                stop_id: feed.pool.intern("S1"),
                stop_lat: Some(0.5),
                stop_lon: Some(0.5),
                ..Default::default()
            }],
            row_numbers: vec![1],
        }
        .into();

        let mut notices = NoticeContainer::new();
        StopLatLonValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, "point_near_origin");
        assert_eq!(
            notice.geometry,
            Some(NoticeGeometry::Point {
                point: NoticeGeometryPoint::new(0.5, 0.5)
            })
        );
    }
}

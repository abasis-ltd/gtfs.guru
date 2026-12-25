use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_UNUSED_SHAPE: &str = "unused_shape";

#[derive(Debug, Default)]
pub struct ShapeUsageValidator;

impl Validator for ShapeUsageValidator {
    fn name(&self) -> &'static str {
        "shape_usage"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(crate::feed::TRIPS_FILE) {
            return;
        }

        let Some(shapes) = &feed.shapes else {
            return;
        };

        let shapes = shapes.packed();
        let mut is_used = vec![false; shapes.lines().len()];
        for shape_id in feed.trips.rows.iter().filter_map(|trip| trip.shape_id) {
            if let Some(position) = shapes.position(shape_id) {
                is_used[position] = true;
            }
        }

        for (line, is_used) in shapes.lines().zip(is_used) {
            if is_used {
                continue;
            }
            let shape_id_value = feed.pool.resolve(line.shape_id());
            let mut notice = ValidationNotice::new(
                CODE_UNUSED_SHAPE,
                NoticeSeverity::Warning,
                "shape is not referenced in trips",
            );
            notice.insert_context_field("shapeId", shape_id_value.as_str());
            notice.insert_context_field("csvRowNumber", line.first_row());
            notice.field_order = vec!["csvRowNumber".into(), "shapeId".into()];
            notices.push(notice);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape_lines::Shapes;
    use crate::CsvTable;
    use gtfs_guru_model::{Shape, Trip};

    #[test]
    fn detects_unused_shape() {
        let _guard = crate::validation_context::set_thorough_mode_enabled(true);
        let mut feed = GtfsFeed::default();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into()],
            rows: vec![Shape {
                shape_id: feed.pool.intern("SH1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }));
        feed.trips = CsvTable {
            headers: vec!["trip_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                shape_id: None,
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        ShapeUsageValidator.validate(&feed, &mut notices);

        assert!(notices.iter().any(|n| n.code == CODE_UNUSED_SHAPE));
        for status in [
            crate::TableStatus::MissingFile,
            crate::TableStatus::ParseError,
        ] {
            feed.table_statuses.insert(crate::feed::TRIPS_FILE, status);
            let mut notices = NoticeContainer::new();
            ShapeUsageValidator.validate(&feed, &mut notices);
            assert!(notices.is_empty());
        }
    }

    #[test]
    fn reports_unused_shapes_by_their_first_row() {
        let mut feed = GtfsFeed::default();
        let point = |shape_id| Shape {
            shape_id: feed.pool.intern(shape_id),
            ..Default::default()
        };
        let trip = |shape_id| Trip {
            shape_id: Some(feed.pool.intern(shape_id)),
            ..Default::default()
        };
        feed.trips = CsvTable {
            rows: ["B", "", "MISSING"].map(trip).into(),
            ..Default::default()
        }
        .into();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: Vec::new(),
            rows: ["C", "", "B", "A", "C"].map(point).into(),
            row_numbers: vec![2, 3, 4, 6, 7],
        }));

        let mut notices = NoticeContainer::new();
        ShapeUsageValidator.validate(&feed, &mut notices);

        let field = |name: &str| -> Vec<_> {
            let notices = notices.iter();
            notices.map(|notice| notice.context[name].clone()).collect()
        };
        assert_eq!(field("shapeId"), ["C", "A"]);
        assert_eq!(field("csvRowNumber"), [2, 6]);
    }

    #[test]
    fn passes_used_shape() {
        let mut feed = GtfsFeed::default();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into()],
            rows: vec![Shape {
                shape_id: feed.pool.intern("SH1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }));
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

        let mut notices = NoticeContainer::new();
        ShapeUsageValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }
}

use crate::java_order::{java_hashmap_iteration_order, java_string_hash};
use crate::shape_lines::ShapeLine;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_SINGLE_SHAPE_POINT: &str = "single_shape_point";

#[derive(Debug, Default)]
pub struct SingleShapePointValidator;

impl Validator for SingleShapePointValidator {
    fn name(&self) -> &'static str {
        "single_shape_point"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let Some(shapes) = &feed.shapes else {
            return;
        };

        // The canonical validator counts in a Java hash map and reports in the
        // order of that map.
        let lines: Vec<ShapeLine> = shapes.packed().lines().collect();
        let lines = java_hashmap_iteration_order(&lines, |line| {
            feed.pool.with_resolved(line.shape_id(), java_string_hash)
        });
        for line in lines {
            if line.len() == 1 {
                let shape_id_value = feed.pool.resolve(line.shape_id());
                let mut notice = ValidationNotice::new(
                    CODE_SINGLE_SHAPE_POINT,
                    NoticeSeverity::Warning,
                    "shape has a single point",
                );
                notice.insert_context_field("csvRowNumber", line.first_row());
                notice.insert_context_field("shapeId", shape_id_value.as_str());
                notice.field_order = vec!["csvRowNumber".into(), "shapeId".into()];
                notices.push(notice);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape_lines::Shapes;
    use crate::CsvTable;
    use gtfs_guru_model::Shape;

    #[test]
    fn detects_single_shape_point() {
        let mut feed = GtfsFeed::default();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into()],
            rows: vec![Shape {
                shape_id: feed.pool.intern("SH1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }));

        let mut notices = NoticeContainer::new();
        SingleShapePointValidator.validate(&feed, &mut notices);

        assert!(notices.iter().any(|n| n.code == CODE_SINGLE_SHAPE_POINT));
    }

    #[test]
    fn reports_in_the_canonical_order() {
        let mut feed = GtfsFeed::default();
        let point = |shape_id| Shape {
            shape_id: feed.pool.intern(shape_id),
            ..Default::default()
        };
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: Vec::new(),
            rows: ["b", "a", "", "q", "a", "c"].map(point).into(),
            row_numbers: vec![2, 3, 4, 6, 7, 8],
        }));

        let mut notices = NoticeContainer::new();
        SingleShapePointValidator.validate(&feed, &mut notices);

        let field = |name: &str| -> Vec<_> {
            let notices = notices.iter();
            notices.map(|notice| notice.context[name].clone()).collect()
        };
        assert_eq!(field("shapeId"), ["q", "b", "c"]);
        assert_eq!(field("csvRowNumber"), [6, 2, 8]);
    }

    #[test]
    fn passes_multiple_shape_points() {
        let mut feed = GtfsFeed::default();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into()],
            rows: vec![
                Shape {
                    shape_id: feed.pool.intern("SH1"),
                    ..Default::default()
                },
                Shape {
                    shape_id: feed.pool.intern("SH1"),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }));

        let mut notices = NoticeContainer::new();
        SingleShapePointValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }
}

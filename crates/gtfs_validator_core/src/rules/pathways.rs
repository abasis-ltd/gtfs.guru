use crate::feed::PATHWAYS_FILE;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_NUMBER_OUT_OF_RANGE: &str = "number_out_of_range";

#[derive(Debug, Default)]
pub struct PathwaysValidator;

impl Validator for PathwaysValidator {
    fn name(&self) -> &'static str {
        "pathways_basic"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if let Some(pathways) = &feed.pathways {
            for (index, pathway) in pathways.rows.iter().enumerate() {
                let row_number = pathways.row_number(index);
                if let Some(traversal) = pathway.traversal_time {
                    if traversal == 0 {
                        notices.push(number_out_of_range_notice(
                            "traversal_time",
                            row_number,
                            "integer",
                            traversal,
                        ));
                    }
                }
            }
        }
    }
}

fn number_out_of_range_notice(
    field: &str,
    row_number: u64,
    field_type: &str,
    field_value: u32,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_NUMBER_OUT_OF_RANGE,
        NoticeSeverity::Error,
        "value out of range",
    );
    notice.set_location(PATHWAYS_FILE, field, row_number);
    notice.insert_context_field("fieldType", field_type);
    notice.insert_context_field("fieldValue", field_value);
    notice.field_order = vec![
        "csvRowNumber".into(),
        "fieldName".into(),
        "fieldType".into(),
        "fieldValue".into(),
        "filename".into(),
    ];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{Pathway, PathwayMode};

    #[test]
    fn detects_zero_traversal_time() {
        let mut feed = GtfsFeed::default();
        feed.pathways = Some(CsvTable {
            headers: vec!["pathway_id".into(), "traversal_time".into()],
            rows: vec![Pathway {
                pathway_id: feed.pool.intern("P1"),
                traversal_time: Some(0),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        PathwaysValidator.validate(&feed, &mut notices);

        assert!(notices.iter().any(|n| n.code == CODE_NUMBER_OUT_OF_RANGE));
    }

    #[test]
    fn passes_valid_pathway() {
        let mut feed = GtfsFeed::default();
        feed.pathways = Some(CsvTable {
            headers: vec![
                "pathway_id".into(),
                "pathway_mode".into(),
                "length".into(),
                "traversal_time".into(),
            ],
            rows: vec![Pathway {
                pathway_id: feed.pool.intern("P1"),
                pathway_mode: PathwayMode::Walkway,
                length: Some(10.0),
                traversal_time: Some(5),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        PathwaysValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }
}

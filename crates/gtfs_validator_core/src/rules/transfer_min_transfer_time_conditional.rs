use crate::feed::TRANSFERS_FILE;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::TransferType;

const CODE_MISSING_REQUIRED_FIELD: &str = "missing_required_field";

/// Validates the conditional requirement of `transfers.min_transfer_time`: it
/// is required when `transfer_type=2` (minimum time transfer).
#[derive(Debug, Default)]
pub struct TransferMinTransferTimeConditionalValidator;

impl Validator for TransferMinTransferTimeConditionalValidator {
    fn name(&self) -> &'static str {
        "transfer_min_transfer_time_conditional"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let Some(transfers) = &feed.transfers else {
            return;
        };

        for (index, transfer) in transfers.rows.iter().enumerate() {
            if transfer.transfer_type == Some(TransferType::MinTime)
                && transfer.min_transfer_time.is_none()
            {
                notices.push(missing_required_field_notice(
                    "min_transfer_time",
                    transfers.row_number(index),
                ));
            }
        }
    }
}

fn missing_required_field_notice(field: &str, row_number: u64) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_MISSING_REQUIRED_FIELD,
        NoticeSeverity::Error,
        "required field is missing",
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("fieldName", field);
    notice.insert_context_field("filename", TRANSFERS_FILE);
    notice.field_order = vec!["csvRowNumber".into(), "fieldName".into(), "filename".into()];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::Transfer;

    fn feed_with(rows: Vec<Transfer>) -> GtfsFeed {
        let row_numbers = (2..2 + rows.len() as u64).collect();
        GtfsFeed {
            transfers: Some(CsvTable {
                headers: vec![
                    "from_stop_id".into(),
                    "to_stop_id".into(),
                    "transfer_type".into(),
                    "min_transfer_time".into(),
                ],
                rows,
                row_numbers,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn detects_missing_min_transfer_time_for_minimum_time_transfer() {
        let feed = feed_with(vec![Transfer {
            transfer_type: Some(TransferType::MinTime),
            min_transfer_time: None,
            ..Default::default()
        }]);

        let mut notices = NoticeContainer::new();
        TransferMinTransferTimeConditionalValidator.validate(&feed, &mut notices);

        let notice = notices.iter().next().expect("one notice");
        assert_eq!(notices.len(), 1);
        assert_eq!(notice.code, CODE_MISSING_REQUIRED_FIELD);
        assert_eq!(notice.severity, NoticeSeverity::Error);
        assert_eq!(
            notice.context.get("fieldName"),
            Some(&serde_json::json!("min_transfer_time"))
        );
        assert_eq!(
            notice.context.get("filename"),
            Some(&serde_json::json!("transfers.txt"))
        );
        assert_eq!(
            notice.context.get("csvRowNumber"),
            Some(&serde_json::json!(2))
        );
    }

    #[test]
    fn passes_minimum_time_transfer_with_min_transfer_time() {
        let feed = feed_with(vec![Transfer {
            transfer_type: Some(TransferType::MinTime),
            min_transfer_time: Some(0),
            ..Default::default()
        }]);

        let mut notices = NoticeContainer::new();
        TransferMinTransferTimeConditionalValidator.validate(&feed, &mut notices);

        assert!(notices.is_empty());
    }

    #[test]
    fn ignores_other_transfer_types() {
        let feed = feed_with(vec![
            Transfer {
                transfer_type: None,
                ..Default::default()
            },
            Transfer {
                transfer_type: Some(TransferType::Recommended),
                ..Default::default()
            },
            Transfer {
                transfer_type: Some(TransferType::Timed),
                ..Default::default()
            },
            Transfer {
                transfer_type: Some(TransferType::Other),
                ..Default::default()
            },
        ]);

        let mut notices = NoticeContainer::new();
        TransferMinTransferTimeConditionalValidator.validate(&feed, &mut notices);

        assert!(notices.is_empty());
    }
}

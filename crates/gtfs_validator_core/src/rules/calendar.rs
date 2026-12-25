use super::duplicate_key::repeated_keys;
use crate::feed::{CALENDAR_DATES_FILE, CALENDAR_FILE};
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_START_AND_END_RANGE_OUT_OF_ORDER: &str = "start_and_end_range_out_of_order";
const CODE_DUPLICATE_KEY: &str = "duplicate_key";

#[derive(Debug, Default)]
pub struct CalendarValidator;

impl Validator for CalendarValidator {
    fn name(&self) -> &'static str {
        "calendar_basic"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if let Some(calendar) = &feed.calendar {
            for (index, row) in calendar.rows.iter().enumerate() {
                let row_number = calendar.row_number(index);
                if row.start_date > row.end_date {
                    let service_id_value = feed.pool.resolve(row.service_id);
                    let mut notice = ValidationNotice::new(
                        CODE_START_AND_END_RANGE_OUT_OF_ORDER,
                        NoticeSeverity::Error,
                        "calendar start_date must be <= end_date",
                    );
                    notice.insert_context_field("csvRowNumber", row_number);
                    notice.insert_context_field("endFieldName", "end_date");
                    notice.insert_context_field("endValue", row.end_date.to_string());
                    notice.insert_context_field("entityId", service_id_value.as_str());
                    notice.insert_context_field("filename", CALENDAR_FILE);
                    notice.insert_context_field("startFieldName", "start_date");
                    notice.insert_context_field("startValue", row.start_date.to_string());
                    notice.field_order = vec![
                        "csvRowNumber".into(),
                        "endFieldName".into(),
                        "endValue".into(),
                        "entityId".into(),
                        "filename".into(),
                        "startFieldName".into(),
                        "startValue".into(),
                    ];
                    notices.push(notice);
                }
            }
        }

        if let Some(table) = &feed.calendar_dates {
            let keys = table.rows.iter().map(|row| (row.service_id, row.date));
            for (index, first) in repeated_keys(keys) {
                notices.push_with(CODE_DUPLICATE_KEY, NoticeSeverity::Error, || {
                    let row = &table.rows[index];
                    let mut notice = ValidationNotice::new(
                        CODE_DUPLICATE_KEY,
                        NoticeSeverity::Error,
                        "duplicate service_id/date in calendar_dates",
                    );
                    notice.insert_context_field("fieldName1", "service_id");
                    notice.insert_context_field("fieldName2", "date");
                    notice.insert_context_field("fieldValue1", feed.pool.resolve(row.service_id));
                    notice.insert_context_field("fieldValue2", row.date.to_string());
                    notice.insert_context_field("filename", CALENDAR_DATES_FILE);
                    notice.insert_context_field("newCsvRowNumber", table.row_number(index));
                    notice.insert_context_field("oldCsvRowNumber", table.row_number(first));
                    notice.field_order = vec![
                        "fieldName1".into(),
                        "fieldName2".into(),
                        "fieldValue1".into(),
                        "fieldValue2".into(),
                        "filename".into(),
                        "newCsvRowNumber".into(),
                        "oldCsvRowNumber".into(),
                    ];
                    notice
                });
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::GtfsDate;

    #[test]
    fn test_calendar_start_after_end() {
        let mut feed = GtfsFeed::default();
        feed.calendar = Some(CsvTable {
            rows: vec![gtfs_guru_model::Calendar {
                service_id: feed.pool.intern("S1"),
                start_date: GtfsDate::parse("20240102").unwrap(),
                end_date: GtfsDate::parse("20240101").unwrap(),
                ..Default::default()
            }],
            ..Default::default()
        });

        let mut notices = NoticeContainer::new();
        CalendarValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices.iter().next().unwrap().code,
            CODE_START_AND_END_RANGE_OUT_OF_ORDER
        );
    }

    #[test]
    fn repeated_dates_of_a_service_reference_its_first_row() {
        let mut feed = GtfsFeed::default();
        let days = [
            ("S1", "20240102"),
            ("S2", "20240102"),
            ("S1", "20240101"),
            ("", "20240101"),
            ("", "20240101"),
            ("S2", "20240102"),
            ("S1", "20240101"),
            ("S2", "20240102"),
        ];
        let rows = days.map(|(service_id, date)| gtfs_guru_model::CalendarDate {
            service_id: feed.pool.intern(service_id),
            date: GtfsDate::parse(date).unwrap(),
            ..Default::default()
        });
        feed.calendar_dates = Some(CsvTable {
            rows: rows.to_vec(),
            ..Default::default()
        });

        let mut notices = NoticeContainer::new();
        CalendarValidator.validate(&feed, &mut notices);

        let found: Vec<_> = notices
            .iter()
            .map(|notice| {
                assert_eq!(notice.code, CODE_DUPLICATE_KEY);
                let row = |field: &str| notice.context[field].as_u64().unwrap();
                let value = |field: &str| notice.context[field].as_str().unwrap();
                (
                    row("oldCsvRowNumber"),
                    row("newCsvRowNumber"),
                    value("fieldValue1"),
                    value("fieldValue2"),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (3, 7, "S2", "20240102"),
                (4, 8, "S1", "20240101"),
                (3, 9, "S2", "20240102"),
            ]
        );
    }
}

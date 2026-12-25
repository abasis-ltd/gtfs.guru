use crate::feed::{AGENCY_FILE, ROUTES_FILE, STOP_TIMES_FILE, TRIPS_FILE};
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, TableStatus, ValidationNotice, Validator};

const CODE_EMPTY_REQUIRED_FILE: &str = "empty_required_file";

/// A required file has a header but no data rows (canonical v9.0
/// `empty_required_file`).
///
/// The canonical loader marks only `agency.txt`, `routes.txt`, `trips.txt`
/// and `stop_times.txt` as required; `stops.txt` is conditionally required
/// (GTFS-Flex) and is not checked. A file without any header is reported as
/// `empty_file` by the loader instead, and a file whose rows failed to parse
/// gets its parse notices, not this one.
#[derive(Debug, Default)]
pub struct RequiredTablesNotEmptyValidator;

impl Validator for RequiredTablesNotEmptyValidator {
    fn name(&self) -> &'static str {
        "required_tables_not_empty"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let (agency, routes, trips) = (&feed.agency, &feed.routes, &feed.trips);
        let stop_times = &feed.stop_times;
        let mut files = [
            (AGENCY_FILE, &agency.headers[..], agency.rows.len()),
            (ROUTES_FILE, &routes.headers[..], routes.rows.len()),
            (TRIPS_FILE, &trips.headers[..], trips.rows.len()),
            (STOP_TIMES_FILE, stop_times.headers(), stop_times.len()),
        ];
        files.sort_by_key(|(file, _, _)| feed.file_index(file));
        for (file, headers, row_count) in files {
            if headers.is_empty() || row_count > 0 {
                continue;
            }
            if feed.table_status(file) != TableStatus::Ok {
                continue;
            }
            let mut notice = ValidationNotice::new(
                CODE_EMPTY_REQUIRED_FILE,
                NoticeSeverity::Error,
                "required file has no data rows",
            );
            notice.file = Some(file.to_string());
            notice.insert_context_field("filename", file);
            notice.field_order = vec!["filename".into()];
            notices.push(notice);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{Agency, Route, StopTime, Trip};

    fn files(notices: &NoticeContainer) -> Vec<String> {
        notices
            .iter()
            .filter(|n| n.code == CODE_EMPTY_REQUIRED_FILE)
            .map(|n| n.context["filename"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn reports_header_only_required_files() {
        let mut feed = GtfsFeed::default();
        feed.agency.headers = vec!["agency_id".into()];
        feed.stops.headers = vec!["stop_id".into()];
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into()],
            ..Default::default()
        }
        .into();

        let mut notices = NoticeContainer::new();
        RequiredTablesNotEmptyValidator.validate(&feed, &mut notices);

        // stops.txt is not a required file; routes/trips are missing.
        assert_eq!(files(&notices), vec![AGENCY_FILE, STOP_TIMES_FILE]);
    }

    #[test]
    fn skips_tables_that_failed_to_parse() {
        let mut feed = GtfsFeed::default();
        feed.agency.headers = vec!["agency_id".into()];
        feed.table_statuses
            .insert(AGENCY_FILE, TableStatus::ParseError);

        let mut notices = NoticeContainer::new();
        RequiredTablesNotEmptyValidator.validate(&feed, &mut notices);
        assert!(notices.is_empty());
    }

    #[test]
    fn passes_when_tables_are_not_empty() {
        let mut feed = GtfsFeed::default();
        feed.agency.headers = vec!["agency_id".into()];
        feed.agency.rows = vec![Agency::default()];
        feed.routes.headers = vec!["route_id".into()];
        feed.routes.rows = vec![Route::default()];
        feed.trips.headers = vec!["trip_id".into()];
        feed.trips.rows = vec![Trip::default()];
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into()],
            rows: vec![StopTime::default()],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        RequiredTablesNotEmptyValidator.validate(&feed, &mut notices);
        assert!(notices.is_empty());
    }
}

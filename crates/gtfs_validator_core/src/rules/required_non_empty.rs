use crate::feed::{AGENCY_FILE, ROUTES_FILE, STOP_TIMES_FILE, TRIPS_FILE};
use crate::{
    CsvTable, GtfsFeed, NoticeContainer, NoticeSeverity, TableStatus, ValidationNotice, Validator,
};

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
        check(feed, AGENCY_FILE, &feed.agency, notices);
        check(feed, ROUTES_FILE, &feed.routes, notices);
        check(feed, TRIPS_FILE, &feed.trips, notices);
        check(feed, STOP_TIMES_FILE, &feed.stop_times, notices);
    }
}

fn check<T>(feed: &GtfsFeed, file: &str, table: &CsvTable<T>, notices: &mut NoticeContainer) {
    if table.headers.is_empty() || !table.rows.is_empty() {
        return;
    }
    if feed.table_status(file) != TableStatus::Ok {
        return;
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

#[cfg(test)]
mod tests {
    use super::*;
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
        feed.stop_times.headers = vec!["trip_id".into()];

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
        feed.stop_times.headers = vec!["trip_id".into()];
        feed.stop_times.rows = vec![StopTime::default()];

        let mut notices = NoticeContainer::new();
        RequiredTablesNotEmptyValidator.validate(&feed, &mut notices);
        assert!(notices.is_empty());
    }
}

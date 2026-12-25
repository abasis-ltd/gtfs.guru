use crate::feed::TRIPS_FILE;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_MISSING_RECOMMENDED_FIELD: &str = "missing_recommended_field";

/// `trips.trip_headsign` is a recommended field since canonical v9.0.
///
/// The canonical validator reports every trip whose headsign is empty, and
/// every trip when the column is absent altogether (no
/// `missing_recommended_column` is emitted for it).
#[derive(Debug, Default)]
pub struct TripHeadsignRecommendedValidator;

impl Validator for TripHeadsignRecommendedValidator {
    fn source_file(&self) -> Option<&'static str> {
        Some(crate::feed::TRIPS_FILE)
    }

    fn name(&self) -> &'static str {
        "trip_headsign_recommended"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let trips = &feed.trips;
        if trips.headers.is_empty() {
            return;
        }
        let has_column = trips
            .headers
            .iter()
            .any(|header| header.trim().eq_ignore_ascii_case("trip_headsign"));
        for (index, trip) in trips.rows.iter().enumerate() {
            let missing = !has_column
                || trip
                    .trip_headsign
                    .as_deref()
                    .map(|value| value.trim().is_empty())
                    .unwrap_or(true);
            if missing {
                notices.push_with(
                    CODE_MISSING_RECOMMENDED_FIELD,
                    NoticeSeverity::Warning,
                    || missing_recommended_field_notice(trips.row_number(index)),
                );
            }
        }
    }
}

fn missing_recommended_field_notice(row_number: u64) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_MISSING_RECOMMENDED_FIELD,
        NoticeSeverity::Warning,
        "recommended field is missing",
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("fieldName", "trip_headsign");
    notice.insert_context_field("filename", TRIPS_FILE);
    notice.field_order = vec!["csvRowNumber".into(), "fieldName".into(), "filename".into()];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CsvTable, KeyedTable};
    use gtfs_guru_model::Trip;

    fn trips(headers: &[&str], headsigns: &[Option<&str>]) -> KeyedTable<Trip> {
        CsvTable {
            headers: headers.iter().map(|h| h.to_string()).collect(),
            rows: headsigns
                .iter()
                .map(|headsign| Trip {
                    trip_headsign: headsign.map(Into::into),
                    ..Default::default()
                })
                .collect(),
            row_numbers: (2..2 + headsigns.len() as u64).collect(),
        }
        .into()
    }

    fn rows(notices: &NoticeContainer) -> Vec<u64> {
        notices
            .iter()
            .filter(|n| n.code == CODE_MISSING_RECOMMENDED_FIELD)
            .map(|n| n.context["csvRowNumber"].as_u64().unwrap())
            .collect()
    }

    #[test]
    fn reports_empty_headsigns() {
        let feed = GtfsFeed {
            trips: trips(
                &["trip_id", "trip_headsign"],
                &[Some("Downtown"), None, Some("  ")],
            ),
            ..Default::default()
        };
        let mut notices = NoticeContainer::new();
        TripHeadsignRecommendedValidator.validate(&feed, &mut notices);
        assert_eq!(rows(&notices), vec![3, 4]);
    }

    #[test]
    fn reports_every_trip_when_column_is_absent() {
        let feed = GtfsFeed {
            trips: trips(&["trip_id"], &[None, None]),
            ..Default::default()
        };
        let mut notices = NoticeContainer::new();
        TripHeadsignRecommendedValidator.validate(&feed, &mut notices);
        assert_eq!(rows(&notices), vec![2, 3]);
    }

    #[test]
    fn ignores_missing_trips_file() {
        let feed = GtfsFeed::default();
        let mut notices = NoticeContainer::new();
        TripHeadsignRecommendedValidator.validate(&feed, &mut notices);
        assert!(notices.is_empty());
    }
}

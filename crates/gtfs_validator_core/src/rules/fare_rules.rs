use crate::feed::{FARE_ATTRIBUTES_FILE, FARE_RULES_FILE, ROUTES_FILE};
use crate::{GtfsFeed, NoticeContainer, Validator};

/// Only thorough mode requires the fares file itself. Whether the ids in fare_rules.txt
/// exist is checked with all other references, in `ReferentialIntegrityValidator`.
#[derive(Debug, Default)]
pub struct FareRulesValidator;

impl Validator for FareRulesValidator {
    fn name(&self) -> &'static str {
        "fare_rules_basic"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if !crate::validation_context::thorough_mode_enabled()
            || feed.table_has_errors(ROUTES_FILE)
            || feed.table_has_errors(FARE_RULES_FILE)
        {
            return;
        }

        if feed.fare_rules.is_some() && feed.fare_attributes.is_none() {
            notices.push_missing_file(FARE_ATTRIBUTES_FILE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::ReferentialIntegrityValidator;
    use crate::CsvTable;
    use crate::TableStatus;
    use gtfs_guru_model::{FareAttribute, FareRule, Route};

    /// Fare F1 and route R1 exist, the only fare rule names these ids.
    fn feed_with_rule(fare_id: &str, route_id: &str) -> GtfsFeed {
        let mut feed = GtfsFeed::default();
        feed.fare_attributes = Some(CsvTable {
            headers: vec!["fare_id".into()],
            rows: vec![FareAttribute {
                fare_id: feed.pool.intern("F1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });
        feed.routes = CsvTable {
            headers: vec!["route_id".into()],
            rows: vec![Route {
                route_id: feed.pool.intern("R1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.fare_rules = Some(CsvTable {
            headers: vec!["fare_id".into(), "route_id".into()],
            rows: vec![FareRule {
                fare_id: feed.pool.intern(fare_id),
                route_id: Some(feed.pool.intern(route_id)),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });
        feed
    }

    fn codes(feed: &GtfsFeed) -> Vec<String> {
        let mut notices = NoticeContainer::new();
        ReferentialIntegrityValidator.validate(feed, &mut notices);
        FareRulesValidator.validate(feed, &mut notices);
        notices.iter().map(|notice| notice.code.clone()).collect()
    }

    #[test]
    fn reports_a_missing_fare_once() {
        let feed = feed_with_rule("UNKNOWN", "R1");
        assert_eq!(codes(&feed), ["foreign_key_violation"]);
    }

    #[test]
    fn reports_a_missing_route_once() {
        let feed = feed_with_rule("F1", "UNKNOWN");
        assert_eq!(codes(&feed), ["foreign_key_violation"]);
    }

    #[test]
    fn passes_valid_rule() {
        assert!(codes(&feed_with_rule("F1", "R1")).is_empty());
    }

    #[test]
    fn requires_fare_attributes_only_in_thorough_mode() {
        let mut feed = feed_with_rule("F1", "R1");
        feed.fare_attributes = None;

        let mut notices = NoticeContainer::new();
        FareRulesValidator.validate(&feed, &mut notices);

        assert!(notices.is_empty());
        let _mode = crate::validation_context::set_thorough_mode_enabled(true);
        FareRulesValidator.validate(&feed, &mut notices);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices.iter().next().unwrap().code, "missing_required_file");
    }

    #[test]
    fn skips_when_routes_missing() {
        let _mode = crate::validation_context::set_thorough_mode_enabled(true);
        let mut feed = feed_with_rule("F1", "R1");
        feed.fare_attributes = None;
        feed.table_statuses
            .insert(ROUTES_FILE, TableStatus::MissingFile);

        let mut notices = NoticeContainer::new();
        FareRulesValidator.validate(&feed, &mut notices);

        assert!(notices.is_empty());
    }
}

use crate::feed::{FARE_ATTRIBUTES_FILE, FARE_RULES_FILE, ROUTES_FILE};
use crate::id_set::IdSet;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_FOREIGN_KEY_VIOLATION: &str = "foreign_key_violation";

#[derive(Debug, Default)]
pub struct FareRulesValidator;

impl Validator for FareRulesValidator {
    fn name(&self) -> &'static str {
        "fare_rules_basic"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(ROUTES_FILE) || feed.table_has_errors(FARE_RULES_FILE) {
            return;
        }

        let fare_attributes = match &feed.fare_attributes {
            Some(table) => Some(
                table
                    .rows
                    .iter()
                    .map(|fare| fare.fare_id)
                    .collect::<IdSet>(),
            ),
            None => None,
        };

        if feed.fare_rules.is_some() && fare_attributes.is_none() {
            notices.push_missing_file(FARE_ATTRIBUTES_FILE);
        }

        if let Some(fare_rules) = &feed.fare_rules {
            let mut report_missing = |field, parent_file, id, index| {
                notices.push_with(CODE_FOREIGN_KEY_VIOLATION, NoticeSeverity::Error, || {
                    let id = feed.pool.resolve(id);
                    let row_number = fare_rules.row_number(index);
                    foreign_key_notice(FARE_RULES_FILE, field, parent_file, field, &id, row_number)
                });
            };
            for (index, rule) in fare_rules.rows.iter().enumerate() {
                if let Some(ref fare_ids) = fare_attributes {
                    let fare_id = rule.fare_id;
                    if fare_id.0 != 0 && !fare_ids.contains(fare_id) {
                        report_missing("fare_id", FARE_ATTRIBUTES_FILE, fare_id, index);
                    }
                }

                if let Some(route_id) = rule.route_id.filter(|id| id.0 != 0) {
                    if feed.routes.position(route_id).is_none() {
                        report_missing("route_id", ROUTES_FILE, route_id, index);
                    }
                }
            }
        }
    }
}

fn foreign_key_notice(
    child_file: &str,
    child_field: &str,
    parent_file: &str,
    parent_field: &str,
    id: &str,
    row_number: u64,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_FOREIGN_KEY_VIOLATION,
        NoticeSeverity::Error,
        format!("missing referenced id {}", id),
    );
    notice.row = Some(row_number);
    notice.field_order = vec![
        "childFieldName".into(),
        "childFilename".into(),
        "csvRowNumber".into(),
        "fieldValue".into(),
        "parentFieldName".into(),
        "parentFilename".into(),
    ];
    notice.insert_context_field("childFieldName", child_field);
    notice.insert_context_field("childFilename", child_file);
    notice.insert_context_field("parentFieldName", parent_field);
    notice.insert_context_field("parentFilename", parent_file);
    notice.insert_context_field("fieldValue", id);
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use crate::TableStatus;
    use gtfs_guru_model::{FareAttribute, FareRule, Route};

    #[test]
    fn detects_missing_fare_id() {
        let mut feed = GtfsFeed::default();
        feed.fare_attributes = Some(CsvTable {
            headers: vec!["fare_id".into()],
            rows: vec![FareAttribute {
                fare_id: feed.pool.intern("F1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });
        feed.fare_rules = Some(CsvTable {
            headers: vec!["fare_id".into()],
            rows: vec![FareRule {
                fare_id: feed.pool.intern("UNKNOWN"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        FareRulesValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices.iter().next().unwrap().code,
            CODE_FOREIGN_KEY_VIOLATION
        );
    }

    #[test]
    fn detects_missing_route_id() {
        let mut feed = GtfsFeed::default();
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
                fare_id: feed.pool.intern("F1"),
                route_id: Some(feed.pool.intern("UNKNOWN")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        FareRulesValidator.validate(&feed, &mut notices);

        assert!(!notices.is_empty());
        assert!(notices.iter().any(|n| n.code == CODE_FOREIGN_KEY_VIOLATION));
    }

    #[test]
    fn passes_valid_rule() {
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
                fare_id: feed.pool.intern("F1"),
                route_id: Some(feed.pool.intern("R1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        FareRulesValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn skips_when_routes_missing() {
        let mut feed = GtfsFeed::default();
        feed.fare_rules = Some(CsvTable {
            headers: vec!["fare_id".into(), "route_id".into()],
            rows: vec![FareRule {
                fare_id: feed.pool.intern("F1"),
                route_id: Some(feed.pool.intern("R1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });
        feed.table_statuses
            .insert(ROUTES_FILE, TableStatus::MissingFile);

        let mut notices = NoticeContainer::new();
        FareRulesValidator.validate(&feed, &mut notices);

        assert!(notices.is_empty());
    }
}

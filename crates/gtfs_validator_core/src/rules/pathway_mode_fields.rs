use crate::feed::PATHWAYS_FILE;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{Pathway, PathwayMode};

const CODE_MISSING_RECOMMENDED_FIELD: &str = "missing_recommended_field";
const CODE_IRRELEVANT_MAX_SLOPE_SET_FOR_PATHWAY_MODE: &str =
    "irrelevant_max_slope_set_for_pathway_mode";

/// Validates the pathway fields whose expectations depend on `pathway_mode`.
///
/// - `length` is recommended for walkways (1), fare gates (6) and exit gates (7).
/// - `stair_count` is recommended for stairs (2).
/// - `traversal_time` is recommended for moving sidewalks (3), escalators (4)
///   and elevators (5).
/// - `max_slope` should only be used with walkways (1) and moving sidewalks (3).
#[derive(Debug, Default)]
pub struct PathwayModeFieldsValidator;

impl Validator for PathwayModeFieldsValidator {
    fn source_file(&self) -> Option<&'static str> {
        Some(crate::feed::PATHWAYS_FILE)
    }

    fn name(&self) -> &'static str {
        "pathway_mode_fields"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let Some(pathways) = &feed.pathways else {
            return;
        };
        for (index, pathway) in pathways.rows.iter().enumerate() {
            validate_pathway(feed, pathway, pathways.row_number(index), notices);
        }
    }
}

fn validate_pathway(
    feed: &GtfsFeed,
    pathway: &Pathway,
    row_number: u64,
    notices: &mut NoticeContainer,
) {
    let mode = pathway.pathway_mode;
    // A missing or unusable pathway_mode is already reported by the parser;
    // without a usable mode there is nothing to check these fields against.
    let Some(mode_number) = pathway_mode_number(mode) else {
        return;
    };

    if recommends_length(mode) && pathway.length.is_none() {
        notices.push(missing_recommended_field_notice("length", row_number));
    }
    if mode == PathwayMode::Stairs && pathway.stair_count.is_none() {
        notices.push(missing_recommended_field_notice("stair_count", row_number));
    }
    if recommends_traversal_time(mode) && pathway.traversal_time.is_none() {
        notices.push(missing_recommended_field_notice(
            "traversal_time",
            row_number,
        ));
    }
    // The spec treats an empty max_slope and a max_slope of 0 alike ("no
    // slope"), so a zero value is not worth reporting.
    if let Some(max_slope) = pathway.max_slope {
        if !allows_max_slope(mode) && max_slope != 0.0 {
            notices.push(irrelevant_max_slope_notice(
                row_number,
                &feed.pool.resolve(pathway.pathway_id),
                mode_number,
                max_slope,
            ));
        }
    }
}

fn pathway_mode_number(mode: PathwayMode) -> Option<i32> {
    match mode {
        PathwayMode::Walkway => Some(1),
        PathwayMode::Stairs => Some(2),
        PathwayMode::MovingSidewalk => Some(3),
        PathwayMode::Escalator => Some(4),
        PathwayMode::Elevator => Some(5),
        PathwayMode::FareGate => Some(6),
        PathwayMode::ExitGate => Some(7),
        PathwayMode::Other => None,
    }
}

fn recommends_length(mode: PathwayMode) -> bool {
    matches!(
        mode,
        PathwayMode::Walkway | PathwayMode::FareGate | PathwayMode::ExitGate
    )
}

fn recommends_traversal_time(mode: PathwayMode) -> bool {
    matches!(
        mode,
        PathwayMode::MovingSidewalk | PathwayMode::Escalator | PathwayMode::Elevator
    )
}

fn allows_max_slope(mode: PathwayMode) -> bool {
    matches!(mode, PathwayMode::Walkway | PathwayMode::MovingSidewalk)
}

fn missing_recommended_field_notice(field: &str, row_number: u64) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_MISSING_RECOMMENDED_FIELD,
        NoticeSeverity::Warning,
        format!("{field} is recommended for this pathway_mode"),
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("fieldName", field);
    notice.insert_context_field("filename", PATHWAYS_FILE);
    notice.field_order = vec!["csvRowNumber".into(), "fieldName".into(), "filename".into()];
    notice
}

fn irrelevant_max_slope_notice(
    row_number: u64,
    pathway_id: &str,
    pathway_mode: i32,
    max_slope: f64,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_IRRELEVANT_MAX_SLOPE_SET_FOR_PATHWAY_MODE,
        NoticeSeverity::Warning,
        "max_slope should only be used with walkways and moving sidewalks",
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("pathwayId", pathway_id);
    notice.insert_context_field("pathwayMode", pathway_mode);
    notice.insert_context_field("maxSlope", max_slope);
    notice.field_order = vec![
        "csvRowNumber".into(),
        "pathwayId".into(),
        "pathwayMode".into(),
        "maxSlope".into(),
    ];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;

    fn run(rows: Vec<Pathway>) -> Vec<ValidationNotice> {
        let mut feed = GtfsFeed::default();
        let rows: Vec<Pathway> = rows
            .into_iter()
            .enumerate()
            .map(|(index, mut row)| {
                row.pathway_id = feed.pool.intern(&format!("P{}", index + 1));
                row
            })
            .collect();
        feed.pathways = Some(CsvTable {
            headers: vec!["pathway_id".into(), "pathway_mode".into()],
            row_numbers: (2..2 + rows.len() as u64).collect(),
            rows,
        });
        let mut notices = NoticeContainer::new();
        PathwayModeFieldsValidator.validate(&feed, &mut notices);
        notices.iter().cloned().collect()
    }

    fn pathway(mode: PathwayMode) -> Pathway {
        Pathway {
            pathway_mode: mode,
            ..Default::default()
        }
    }

    fn missing_fields(notices: &[ValidationNotice]) -> Vec<String> {
        notices
            .iter()
            .filter(|notice| notice.code == CODE_MISSING_RECOMMENDED_FIELD)
            .map(|notice| notice.context["fieldName"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn recommends_fields_per_pathway_mode() {
        let cases = [
            (PathwayMode::Walkway, vec!["length"]),
            (PathwayMode::Stairs, vec!["stair_count"]),
            (PathwayMode::MovingSidewalk, vec!["traversal_time"]),
            (PathwayMode::Escalator, vec!["traversal_time"]),
            (PathwayMode::Elevator, vec!["traversal_time"]),
            (PathwayMode::FareGate, vec!["length"]),
            (PathwayMode::ExitGate, vec!["length"]),
            (PathwayMode::Other, vec![]),
        ];
        for (mode, expected) in cases {
            assert_eq!(
                missing_fields(&run(vec![pathway(mode)])),
                expected,
                "{mode:?}"
            );
        }
    }

    #[test]
    fn passes_pathways_with_recommended_fields() {
        let notices = run(vec![
            Pathway {
                length: Some(10.0),
                ..pathway(PathwayMode::Walkway)
            },
            Pathway {
                stair_count: Some(-3),
                ..pathway(PathwayMode::Stairs)
            },
            Pathway {
                traversal_time: Some(30),
                ..pathway(PathwayMode::Elevator)
            },
        ]);

        assert!(notices.is_empty(), "{notices:?}");
    }

    #[test]
    fn detects_irrelevant_max_slope() {
        let notices = run(vec![Pathway {
            stair_count: Some(10),
            max_slope: Some(0.5),
            ..pathway(PathwayMode::Stairs)
        }]);

        assert_eq!(notices.len(), 1);
        let notice = &notices[0];
        assert_eq!(notice.code, CODE_IRRELEVANT_MAX_SLOPE_SET_FOR_PATHWAY_MODE);
        assert_eq!(notice.severity, NoticeSeverity::Warning);
        assert_eq!(notice.context["csvRowNumber"], serde_json::json!(2));
        assert_eq!(notice.context["pathwayId"], serde_json::json!("P1"));
        assert_eq!(notice.context["pathwayMode"], serde_json::json!(2));
        assert_eq!(notice.context["maxSlope"], serde_json::json!(0.5));
    }

    #[test]
    fn allows_max_slope_for_walkways_moving_sidewalks_and_zero() {
        let notices = run(vec![
            Pathway {
                length: Some(1.0),
                max_slope: Some(0.1),
                ..pathway(PathwayMode::Walkway)
            },
            Pathway {
                traversal_time: Some(1),
                max_slope: Some(-0.1),
                ..pathway(PathwayMode::MovingSidewalk)
            },
            Pathway {
                traversal_time: Some(1),
                max_slope: Some(0.0),
                ..pathway(PathwayMode::Elevator)
            },
            Pathway {
                max_slope: Some(0.3),
                ..pathway(PathwayMode::Other)
            },
        ]);

        assert!(notices.is_empty(), "{notices:?}");
    }
}

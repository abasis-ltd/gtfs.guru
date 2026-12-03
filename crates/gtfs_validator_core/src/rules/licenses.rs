use std::collections::HashMap;

use crate::feed::{GTFS_FILE_NAMES, LICENSES_FILE, LOCATIONS_GEOJSON_FILE};
use crate::spdx_licenses::SPDX_LICENSES;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, TableStatus, ValidationNotice, Validator};

const CODE_DUPLICATE_KEY: &str = "duplicate_key";
const CODE_UNKNOWN_TABLE_NAME: &str = "licenses_unknown_table_name";
const CODE_MISSING_LICENSE: &str = "missing_license_spdx_id_or_custom_license_url";
const CODE_FORBIDDEN_LICENSE: &str = "forbidden_license_spdx_id_or_custom_license_url";
const CODE_INVALID_SPDX_ID: &str = "invalid_license_spdx_id";
const CODE_DEPRECATED_SPDX_ID: &str = "deprecated_license_spdx_id";

const LICENSED_TABLE_NAME: &str = "licensed_table_name";
const LICENSE_SPDX_ID: &str = "license_spdx_id";
const GEOJSON_TABLE_NAME: &str = "locations";

/// Validates `licenses.txt` (canonical v9.0 `LicenseValidator` plus the
/// table's primary key check).
///
/// `licensed_table_name` is the primary key. Identical non-empty values are
/// reported first, as the canonical loader does; then each record is checked
/// in order, and duplicates the primary key cannot see are reported: a second
/// feed-wide (empty) license, and names that differ only by case or by
/// `locations` / `locations.geojson`.
#[derive(Debug, Default)]
pub struct LicensesValidator;

impl Validator for LicensesValidator {
    fn name(&self) -> &'static str {
        "licenses"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let Some(licenses) = feed.licenses.as_ref() else {
            return;
        };
        if feed.table_status(LICENSES_FILE) != TableStatus::Ok {
            return;
        }

        let table_name = |index: usize| -> &str {
            licenses.rows[index]
                .licensed_table_name
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
        };

        // Primary key: identical, non-empty values.
        let mut first_by_name: HashMap<&str, u64> = HashMap::new();
        for index in 0..licenses.rows.len() {
            let name = table_name(index);
            if name.is_empty() {
                continue;
            }
            let row_number = licenses.row_number(index);
            match first_by_name.get(name) {
                Some(&first) => notices.push(duplicate_key_notice(first, row_number, name)),
                None => {
                    first_by_name.insert(name, row_number);
                }
            }
        }

        // The canonical `LicenseValidator` takes the whole feed as a
        // dependency, so it is skipped when any table failed to parse; the
        // primary key check above runs at load time and is not.
        if !feed.parsed_successfully() {
            return;
        }

        let mut first_feed_wide: Option<u64> = None;
        let mut first_by_normalized: HashMap<String, (u64, &str)> = HashMap::new();
        for (index, license) in licenses.rows.iter().enumerate() {
            let row_number = licenses.row_number(index);
            let name = table_name(index);
            let spdx_id = non_empty(license.license_spdx_id.as_deref());
            let custom_url = non_empty(license.custom_license_url.as_deref());

            if !name.is_empty() && !is_known_table_name(name) {
                notices.push(field_notice(
                    CODE_UNKNOWN_TABLE_NAME,
                    NoticeSeverity::Warning,
                    "licensed_table_name does not match a GTFS file",
                    row_number,
                    LICENSED_TABLE_NAME,
                    name,
                ));
            }
            match (spdx_id, custom_url) {
                (None, None) => notices.push(row_notice(
                    CODE_MISSING_LICENSE,
                    NoticeSeverity::Error,
                    "one of license_spdx_id or custom_license_url is required",
                    row_number,
                )),
                (Some(_), Some(_)) => notices.push(row_notice(
                    CODE_FORBIDDEN_LICENSE,
                    NoticeSeverity::Error,
                    "license_spdx_id and custom_license_url are both set",
                    row_number,
                )),
                _ => {}
            }
            if let Some(spdx_id) = spdx_id {
                match spdx_deprecated(spdx_id) {
                    None => notices.push(field_notice(
                        CODE_INVALID_SPDX_ID,
                        NoticeSeverity::Error,
                        "license_spdx_id is not in the SPDX License List",
                        row_number,
                        LICENSE_SPDX_ID,
                        spdx_id,
                    )),
                    Some(true) => notices.push(field_notice(
                        CODE_DEPRECATED_SPDX_ID,
                        NoticeSeverity::Warning,
                        "license_spdx_id is a deprecated SPDX identifier",
                        row_number,
                        LICENSE_SPDX_ID,
                        spdx_id,
                    )),
                    Some(false) => {}
                }
            }

            if name.is_empty() {
                match first_feed_wide {
                    None => first_feed_wide = Some(row_number),
                    Some(first) => notices.push(duplicate_key_notice(first, row_number, "")),
                }
                continue;
            }
            match first_by_normalized.get(&normalize_table_name(name)) {
                // Identical values were reported by the primary key check.
                Some(&(first, first_name)) if first_name != name => {
                    notices.push(duplicate_key_notice(first, row_number, name));
                }
                Some(_) => {}
                None => {
                    first_by_normalized.insert(normalize_table_name(name), (row_number, name));
                }
            }
        }
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// Lowercases the name and maps `locations.geojson` to `locations`.
fn normalize_table_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower == LOCATIONS_GEOJSON_FILE {
        GEOJSON_TABLE_NAME.to_string()
    } else {
        lower
    }
}

/// A `.txt` file is named without its extension; `locations.geojson` may be
/// named `locations` or `locations.geojson`. Matching is case-insensitive.
fn is_known_table_name(name: &str) -> bool {
    if normalize_table_name(name) == GEOJSON_TABLE_NAME {
        return true;
    }
    let file = format!("{name}.txt");
    GTFS_FILE_NAMES
        .iter()
        .any(|known| known.eq_ignore_ascii_case(&file))
}

/// `Some(deprecated)` for an identifier in the SPDX list, matched
/// case-insensitively; `None` for an unknown one.
fn spdx_deprecated(id: &str) -> Option<bool> {
    let lower = id.to_ascii_lowercase();
    SPDX_LICENSES
        .binary_search_by(|(key, _)| (*key).cmp(lower.as_str()))
        .ok()
        .map(|index| SPDX_LICENSES[index].1)
}

fn duplicate_key_notice(first_row: u64, row_number: u64, value: &str) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_DUPLICATE_KEY,
        NoticeSeverity::Error,
        "Duplicate primary key value",
    );
    notice.insert_context_field("filename", LICENSES_FILE);
    notice.insert_context_field("oldCsvRowNumber", first_row);
    notice.insert_context_field("newCsvRowNumber", row_number);
    notice.insert_context_field("fieldName1", LICENSED_TABLE_NAME);
    notice.insert_context_field("fieldValue1", value);
    notice.field_order = vec![
        "filename".into(),
        "oldCsvRowNumber".into(),
        "newCsvRowNumber".into(),
        "fieldName1".into(),
        "fieldValue1".into(),
    ];
    notice
}

fn field_notice(
    code: &str,
    severity: NoticeSeverity,
    message: &str,
    row_number: u64,
    field_name: &str,
    field_value: &str,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(code, severity, message);
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("fieldName", field_name);
    notice.insert_context_field("fieldValue", field_value);
    notice.insert_context_field("filename", LICENSES_FILE);
    notice.field_order = vec![
        "csvRowNumber".into(),
        "fieldName".into(),
        "fieldValue".into(),
        "filename".into(),
    ];
    notice
}

fn row_notice(
    code: &str,
    severity: NoticeSeverity,
    message: &str,
    row_number: u64,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(code, severity, message);
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("filename", LICENSES_FILE);
    notice.field_order = vec!["csvRowNumber".into(), "filename".into()];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::License;

    fn feed(rows: &[(&str, &str, &str)]) -> GtfsFeed {
        GtfsFeed {
            licenses: Some(CsvTable {
                headers: vec![
                    LICENSED_TABLE_NAME.into(),
                    LICENSE_SPDX_ID.into(),
                    "custom_license_url".into(),
                ],
                rows: rows
                    .iter()
                    .map(|(name, id, url)| License {
                        licensed_table_name: Some((*name).into()),
                        license_spdx_id: Some((*id).into()),
                        custom_license_url: Some((*url).into()),
                    })
                    .collect(),
                row_numbers: (2..2 + rows.len() as u64).collect(),
            }),
            ..Default::default()
        }
    }

    fn run(feed: &GtfsFeed) -> Vec<(String, u64)> {
        let mut notices = NoticeContainer::new();
        LicensesValidator.validate(feed, &mut notices);
        notices
            .iter()
            .map(|n| {
                let row = n
                    .context
                    .get("csvRowNumber")
                    .or_else(|| n.context.get("newCsvRowNumber"))
                    .and_then(|v| v.as_u64())
                    .unwrap();
                (n.code.clone(), row)
            })
            .collect()
    }

    #[test]
    fn spdx_table_is_sorted_and_case_insensitive() {
        assert!(SPDX_LICENSES.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(spdx_deprecated("MIT"), Some(false));
        assert_eq!(spdx_deprecated("cc-by-4.0"), Some(false));
        assert_eq!(spdx_deprecated("GPL-3.0"), Some(true));
        assert_eq!(spdx_deprecated("Not-A-License"), None);
    }

    #[test]
    fn known_table_names() {
        assert!(is_known_table_name("stops"));
        assert!(is_known_table_name("Stops"));
        assert!(is_known_table_name("locations"));
        assert!(is_known_table_name("Locations.GeoJSON"));
        assert!(is_known_table_name("licenses"));
        assert!(!is_known_table_name("stops.txt"));
        assert!(!is_known_table_name("busses"));
    }

    #[test]
    fn reports_license_problems() {
        let feed = feed(&[
            ("", "CC-BY-4.0", ""),
            ("stops", "", ""),
            ("routes", "MIT", "https://example.com"),
            ("trips", "Nope", ""),
            ("shapes", "GPL-3.0", ""),
            ("busses", "MIT", ""),
        ]);
        assert_eq!(
            run(&feed),
            vec![
                (CODE_MISSING_LICENSE.into(), 3),
                (CODE_FORBIDDEN_LICENSE.into(), 4),
                (CODE_INVALID_SPDX_ID.into(), 5),
                (CODE_DEPRECATED_SPDX_ID.into(), 6),
                (CODE_UNKNOWN_TABLE_NAME.into(), 7),
            ]
        );
    }

    #[test]
    fn reports_duplicates_like_the_canonical_validator() {
        let feed = feed(&[
            ("stops", "MIT", ""),
            ("Stops", "MIT", ""),
            ("stops", "MIT", ""),
            ("", "MIT", ""),
            ("", "MIT", ""),
            ("locations", "MIT", ""),
            ("locations.geojson", "MIT", ""),
        ]);
        assert_eq!(
            run(&feed),
            vec![
                // Primary key check first.
                (CODE_DUPLICATE_KEY.into(), 4),
                // Then the validator, in row order.
                (CODE_DUPLICATE_KEY.into(), 3),
                (CODE_DUPLICATE_KEY.into(), 6),
                (CODE_DUPLICATE_KEY.into(), 8),
            ]
        );
    }

    #[test]
    fn skips_tables_that_failed_to_parse() {
        let mut feed = feed(&[("", "", "")]);
        feed.table_statuses
            .insert(LICENSES_FILE, TableStatus::ParseError);
        assert!(run(&feed).is_empty());
    }
}

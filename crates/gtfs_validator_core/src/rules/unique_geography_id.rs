use gtfs_guru_model::StringId;

use crate::java_order::{java_grouping_by, java_string_hash};
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_DUPLICATE_GEOGRAPHY_ID: &str = "duplicate_geography_id";

#[derive(Debug, Default)]
pub struct UniqueGeographyIdValidator;

impl Validator for UniqueGeographyIdValidator {
    fn name(&self) -> &'static str {
        "unique_geography_id"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        // Only ids of different files are compared, and stops are always there.
        if feed.locations.is_none() && feed.location_groups.is_none() {
            return;
        }

        // The canonical validator collects the ids in this order: features,
        // stops, location groups.
        let mut ids: Vec<(StringId, (GeographySource, u64))> = Vec::new();
        if let Some(locations) = &feed.locations {
            if !locations.has_fatal_errors() {
                for (location_id, index) in &locations.feature_index_by_id {
                    ids.push((*location_id, (GeographySource::GeoJson, *index as u64)));
                }
                ids.sort_unstable_by_key(|(_, (_, index))| *index);
            }
        }
        for (index, stop) in feed.stops.rows.iter().enumerate() {
            let row_number = feed.stops.row_number(index);
            ids.push((stop.stop_id, (GeographySource::Stop, row_number)));
        }
        if let Some(location_groups) = &feed.location_groups {
            for (index, group) in location_groups.rows.iter().enumerate() {
                let row_number = location_groups.row_number(index);
                ids.push((
                    group.location_group_id,
                    (GeographySource::LocationGroup, row_number),
                ));
            }
        }
        ids.retain(|(id, _)| id.0 != 0);

        // It groups them in a Java hash map and reports in the order of that map.
        let by_id = java_grouping_by(ids, |id| feed.pool.with_resolved(*id, java_string_hash));
        for (id, entries) in by_id {
            let first_row = |wanted| {
                let entry = entries.iter().find(|(source, _)| *source == wanted);
                entry.map(|(_, row)| *row)
            };
            let stop_row = first_row(GeographySource::Stop);
            let location_group_row = first_row(GeographySource::LocationGroup);
            let feature_index = first_row(GeographySource::GeoJson);
            let files = [stop_row, location_group_row, feature_index];
            if files.iter().flatten().count() > 1 {
                notices.push(duplicate_id_notice(
                    feed.pool.resolve(id).as_str(),
                    stop_row,
                    location_group_row,
                    feature_index,
                ));
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GeographySource {
    Stop,
    LocationGroup,
    GeoJson,
}

fn duplicate_id_notice(
    id_value: &str,
    stop_row: Option<u64>,
    location_group_row: Option<u64>,
    feature_index: Option<u64>,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_DUPLICATE_GEOGRAPHY_ID,
        NoticeSeverity::Error,
        format!(
            "geography id '{}' is duplicated across multiple files",
            id_value
        ),
    );
    if let Some(row_number) = stop_row {
        notice.insert_context_field("csvRowNumberA", row_number);
    }
    if let Some(row_number) = location_group_row {
        notice.insert_context_field("csvRowNumberB", row_number);
    }
    if let Some(index) = feature_index {
        notice.insert_context_field("featureIndex", index);
    }
    notice.insert_context_field("geographyId", id_value);
    notice.field_order = vec![
        "csvRowNumberA".into(),
        "csvRowNumberB".into(),
        "featureIndex".into(),
        "geographyId".into(),
    ];
    notice
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::geojson::LocationsGeoJson;
    use crate::CsvTable;
    use gtfs_guru_model::{LocationGroup, LocationGroupStop, Stop};

    fn feed_with(stop_ids: &[&str], location_group_ids: &[&str]) -> GtfsFeed {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: stop_ids
                .iter()
                .map(|id| Stop {
                    stop_id: feed.pool.intern(id),
                    ..Default::default()
                })
                .collect(),
            row_numbers: (2..stop_ids.len() as u64 + 2).collect(),
        }
        .into();
        feed.location_groups = Some(CsvTable {
            headers: vec!["location_group_id".into()],
            rows: location_group_ids
                .iter()
                .map(|id| LocationGroup {
                    location_group_id: feed.pool.intern(id),
                    location_group_name: None,
                    location_group_desc: None,
                })
                .collect(),
            row_numbers: (2..location_group_ids.len() as u64 + 2).collect(),
        });
        feed
    }

    /// The notices as (id, row in stops.txt, row in location_groups.txt, index
    /// of the feature).
    fn duplicates(feed: &GtfsFeed) -> Vec<(String, Option<u64>, Option<u64>, Option<u64>)> {
        let mut notices = NoticeContainer::new();
        UniqueGeographyIdValidator.validate(feed, &mut notices);
        let number = |notice: &ValidationNotice, field: &str| {
            notice.context.get(field).and_then(|value| value.as_u64())
        };
        notices
            .iter()
            .map(|notice| {
                (
                    notice.context["geographyId"].as_str().unwrap().to_string(),
                    number(notice, "csvRowNumberA"),
                    number(notice, "csvRowNumberB"),
                    number(notice, "featureIndex"),
                )
            })
            .collect()
    }

    #[test]
    fn detects_duplicate_id_between_stops_and_location_groups() {
        let feed = feed_with(&["ID1"], &["ID1"]);
        assert_eq!(
            duplicates(&feed),
            [("ID1".to_string(), Some(2), Some(2), None)]
        );
    }

    #[test]
    fn compares_all_three_files_in_the_canonical_order() {
        let mut feed = feed_with(&["b", "a", "q"], &["a", "x", "q"]);
        let feature_ids = ["b", "x", "alone", "q"].map(|id| feed.pool.intern(id));
        feed.locations = Some(LocationsGeoJson {
            location_ids: feature_ids.into(),
            bounds_by_id: HashMap::new(),
            feature_index_by_id: feature_ids.into_iter().zip(0..).collect(),
            notices: Vec::new(),
        });

        assert_eq!(
            duplicates(&feed),
            [
                ("a".to_string(), Some(3), Some(2), None),
                ("q".to_string(), Some(4), Some(4), Some(3)),
                ("b".to_string(), Some(2), None, Some(0)),
                ("x".to_string(), None, Some(3), Some(1)),
            ]
        );
    }

    #[test]
    fn ids_of_location_group_stops_are_only_references() {
        let mut feed = feed_with(&["ID1"], &["LG1"]);
        feed.location_group_stops = Some(CsvTable {
            headers: vec!["location_group_id".into()],
            rows: vec![LocationGroupStop {
                location_group_id: feed.pool.intern("ID1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });
        assert!(duplicates(&feed).is_empty());
    }

    #[test]
    fn passes_unique_ids() {
        assert!(duplicates(&feed_with(&["S1", "S1"], &["LG1"])).is_empty());
    }
}

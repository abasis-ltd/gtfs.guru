use rustc_hash::FxHashSet;

use crate::trip_patterns::TripRun;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::LocationType;
use gtfs_guru_model::StringId;

const CODE_STOP_WITHOUT_ZONE_ID: &str = "stop_without_zone_id";

#[derive(Debug, Default)]
pub struct StopZoneIdValidator;

impl Validator for StopZoneIdValidator {
    fn name(&self) -> &'static str {
        "stop_zone_id"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let fare_rules = match &feed.fare_rules {
            Some(fare_rules) if !fare_rules.rows.is_empty() => fare_rules,
            _ => return,
        };
        if !fare_rules_use_zones(fare_rules) {
            return;
        }

        let route_ids_with_zones: FxHashSet<gtfs_guru_model::StringId> = fare_rules
            .rows
            .iter()
            .filter(|rule| fare_rule_has_zone_fields(rule))
            .filter_map(|rule| rule.route_id)
            .filter(|route_id| route_id.0 != 0)
            .collect();
        if route_ids_with_zones.is_empty() {
            return;
        }

        // Of a repeated trip_id, the last row with a route_id counts.
        let patterns = feed.stop_times.patterns();
        let mut has_zones = vec![false; patterns.trips().len()];
        for trip in feed.trips.rows.iter().filter(|trip| trip.route_id.0 != 0) {
            if let Some(position) = patterns.position(trip.trip_id) {
                has_zones[position] = route_ids_with_zones.contains(&trip.route_id);
            }
        }

        let trips = patterns.trips().iter().zip(has_zones);
        let patterns_with_zones: FxHashSet<u32> = trips
            .filter(|(_, has_zones)| *has_zones)
            .map(|(trip, _)| trip.pattern)
            .collect();

        let mut stop_ids_with_zones: FxHashSet<StringId> = FxHashSet::default();
        let mut buffer = Vec::new();
        for pattern in patterns_with_zones {
            let trip = patterns.read(&TripRun::of_pattern(pattern), &mut buffer);
            stop_ids_with_zones.extend(trip.rows.iter().map(|stop_time| stop_time.stop_id));
        }

        for (index, stop) in feed.stops.rows.iter().enumerate() {
            let row_number = feed.stops.row_number(index);
            let stop_id = stop.stop_id;
            if stop_id.0 == 0 {
                continue;
            }
            let location_type = stop.location_type.unwrap_or(LocationType::StopOrPlatform);
            if location_type != LocationType::StopOrPlatform {
                continue;
            }
            if stop.zone_id.unwrap_or(StringId(0)).0 != 0 {
                continue;
            }
            if stop_ids_with_zones.contains(&stop_id) {
                let stop_id_value = feed.pool.resolve(stop_id);
                let mut notice = ValidationNotice::new(
                    CODE_STOP_WITHOUT_ZONE_ID,
                    NoticeSeverity::Info,
                    "stop is missing zone_id required by fare rules",
                );
                notice.insert_context_field("csvRowNumber", row_number);
                notice.insert_context_field("stopId", stop_id_value.as_str());
                notice.insert_context_field("stopName", stop.stop_name.as_deref().unwrap_or(""));
                notice.field_order =
                    vec!["csvRowNumber".into(), "stopId".into(), "stopName".into()];
                notices.push(notice);
            }
        }
    }
}

fn fare_rules_use_zones(fare_rules: &crate::CsvTable<gtfs_guru_model::FareRule>) -> bool {
    fare_rules.rows.iter().any(fare_rule_has_zone_fields)
}

fn fare_rule_has_zone_fields(rule: &gtfs_guru_model::FareRule) -> bool {
    rule.origin_id.unwrap_or(StringId(0)).0 != 0
        || rule.destination_id.unwrap_or(StringId(0)).0 != 0
        || rule.contains_id.unwrap_or(StringId(0)).0 != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{FareRule, Stop, StopTime, Trip};

    #[test]
    fn detects_missing_zone_id() {
        let mut feed = GtfsFeed::default();
        feed.fare_rules = Some(CsvTable {
            headers: vec!["fare_id".into(), "route_id".into(), "origin_id".into()],
            rows: vec![FareRule {
                fare_id: feed.pool.intern("F1"),
                route_id: Some(feed.pool.intern("R1")),
                origin_id: Some(feed.pool.intern("Z1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "route_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                route_id: feed.pool.intern("R1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_id".into()],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "zone_id".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("S1"),
                zone_id: None, // Missing
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        StopZoneIdValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices.iter().next().unwrap().code,
            CODE_STOP_WITHOUT_ZONE_ID
        );
    }

    #[test]
    fn the_last_route_of_a_repeated_trip_counts() {
        let mut feed = GtfsFeed::default();
        let [with_zones, other, blank] = ["R1", "R2", ""].map(|id| feed.pool.intern(id));
        feed.fare_rules = Some(CsvTable {
            headers: vec!["fare_id".into(), "route_id".into(), "origin_id".into()],
            rows: vec![FareRule {
                fare_id: feed.pool.intern("F1"),
                route_id: Some(with_zones),
                origin_id: Some(feed.pool.intern("Z1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });
        // Every trip only stops at the stop with its own name.
        let ids = ["GAINS", "LOSES", "KEEPS", "UNKNOWN", ""].map(|id| feed.pool.intern(id));
        let [gains, loses, keeps, _, no_trip] = ids;
        let trip = |(trip_id, route_id)| Trip {
            trip_id,
            route_id,
            ..Default::default()
        };
        let trips = [
            (gains, other),
            (gains, with_zones),
            (loses, with_zones),
            (loses, other),
            (keeps, with_zones),
            (keeps, blank),
            (no_trip, with_zones),
        ];
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "route_id".into()],
            rows: trips.map(trip).to_vec(),
            row_numbers: (2..9).collect(),
        }
        .into();
        let mut stop_times = ids.map(|id| StopTime {
            trip_id: id,
            stop_id: id,
            ..Default::default()
        });
        stop_times[4].stop_id = feed.pool.intern("WITHOUT TRIP");
        let stop_ids = stop_times.each_ref().map(|stop_time| stop_time.stop_id);
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_id".into()],
            rows: stop_times.to_vec(),
            row_numbers: (2..7).collect(),
        }
        .into();
        let stop = |stop_id| Stop {
            stop_id,
            ..Default::default()
        };
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: stop_ids.map(stop).to_vec(),
            row_numbers: (2..7).collect(),
        }
        .into();

        let mut notices = NoticeContainer::new();
        StopZoneIdValidator.validate(&feed, &mut notices);

        let reported: Vec<_> = notices
            .iter()
            .map(|notice| notice.context["stopId"].as_str().unwrap())
            .collect();
        assert_eq!(reported, ["GAINS", "KEEPS"]);
    }

    #[test]
    fn passes_when_zone_id_present() {
        let mut feed = GtfsFeed::default();
        feed.fare_rules = Some(CsvTable {
            headers: vec!["fare_id".into(), "route_id".into(), "origin_id".into()],
            rows: vec![FareRule {
                fare_id: feed.pool.intern("F1"),
                route_id: Some(feed.pool.intern("R1")),
                origin_id: Some(feed.pool.intern("Z1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "route_id".into()],
            rows: vec![Trip {
                trip_id: feed.pool.intern("T1"),
                route_id: feed.pool.intern("R1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_id".into()],
            rows: vec![StopTime {
                trip_id: feed.pool.intern("T1"),
                stop_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "zone_id".into()],
            rows: vec![Stop {
                stop_id: feed.pool.intern("S1"),
                zone_id: Some(feed.pool.intern("Z1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();

        let mut notices = NoticeContainer::new();
        StopZoneIdValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }
}

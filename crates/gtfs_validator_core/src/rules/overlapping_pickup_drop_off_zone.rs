use super::by_pattern::{check_patterns, Order};
use crate::{
    validation_context::{notice_group_limit, thorough_mode_enabled},
    GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator,
};
use gtfs_guru_model::{PickupDropOffType, StopTime, StringId};

const CODE_OVERLAPPING_ZONE_AND_WINDOW: &str = "overlapping_zone_and_pickup_drop_off_window";

#[derive(Debug, Default)]
pub struct OverlappingPickupDropOffZoneValidator;

impl Validator for OverlappingPickupDropOffZoneValidator {
    fn name(&self) -> &'static str {
        "overlapping_pickup_drop_off_zone"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if !thorough_mode_enabled() {
            return;
        }
        let locations = feed.locations.as_ref();
        let limit = notice_group_limit().unwrap_or(usize::MAX);

        check_patterns(feed, Order::Java, notices, |trip, notices| {
            // Only stop times with a complete window can overlap.
            let stop_times: Vec<&StopTime> = trip
                .rows
                .iter()
                .filter(|stop_time| {
                    stop_time.start_pickup_drop_off_window.is_some()
                        && stop_time.end_pickup_drop_off_window.is_some()
                })
                .collect();
            validate_trip(trip.trip_id, &stop_times, locations, feed, limit, notices);
        });
    }
}

fn validate_trip(
    trip_id: StringId,
    stop_times: &[&StopTime],
    locations: Option<&crate::geojson::LocationsGeoJson>,
    feed: &GtfsFeed,
    limit: usize,
    notices: &mut NoticeContainer,
) {
    let mut overlaps = 0;
    for i in 0..stop_times.len() {
        for j in (i + 1)..stop_times.len() {
            let stop_time_a = stop_times[i];
            let stop_time_b = stop_times[j];

            if should_skip_pair(stop_time_a, stop_time_b) {
                continue;
            }

            let (Some(start_a), Some(end_a)) = (
                stop_time_a.start_pickup_drop_off_window,
                stop_time_a.end_pickup_drop_off_window,
            ) else {
                continue;
            };
            let (Some(start_b), Some(end_b)) = (
                stop_time_b.start_pickup_drop_off_window,
                stop_time_b.end_pickup_drop_off_window,
            ) else {
                continue;
            };

            if !windows_overlap(start_a, end_a, start_b, end_b) {
                continue;
            }

            let location_id_a = stop_time_a.location_id.filter(|id| id.0 != 0);
            let location_id_b = stop_time_b.location_id.filter(|id| id.0 != 0);
            let group_id_a = stop_time_a.location_group_id.filter(|id| id.0 != 0);
            let group_id_b = stop_time_b.location_group_id.filter(|id| id.0 != 0);

            let mut overlap = false;

            // Case 1: Same location_id or location_group_id
            if (location_id_a.is_some() && location_id_a == location_id_b)
                || (group_id_a.is_some() && group_id_a == group_id_b)
            {
                overlap = true;
            }
            // Case 2: Geospatial overlap of different location_ids
            else if let (Some(loc_a), Some(loc_b), Some(locs)) =
                (location_id_a, location_id_b, locations)
            {
                if loc_a != loc_b {
                    if let (Some(bounds_a), Some(bounds_b)) =
                        (locs.bounds_by_id.get(&loc_a), locs.bounds_by_id.get(&loc_b))
                    {
                        if bounds_a.overlaps(bounds_b) {
                            overlap = true;
                        }
                    }
                }
            }

            if overlap {
                // A long trip can have millions of overlaps, so those past the
                // limit are only counted.
                overlaps += 1;
                if overlaps > limit {
                    continue;
                }
                let location_id1_value =
                    location_id_a.or(group_id_a).map(|id| feed.pool.resolve(id));
                let location_id2_value =
                    location_id_b.or(group_id_b).map(|id| feed.pool.resolve(id));
                let location_id1 = location_id1_value
                    .as_ref()
                    .map(|value| value.as_str())
                    .unwrap_or("");
                let location_id2 = location_id2_value
                    .as_ref()
                    .map(|value| value.as_str())
                    .unwrap_or("");
                let trip_id_value = feed.pool.resolve(trip_id);
                let mut notice = ValidationNotice::new(
                    CODE_OVERLAPPING_ZONE_AND_WINDOW,
                    NoticeSeverity::Error,
                    "overlapping pickup/drop-off windows and zones for the same trip",
                );
                notice.insert_context_field("endPickupDropOffWindow1", time_value(end_a));
                notice.insert_context_field("endPickupDropOffWindow2", time_value(end_b));
                notice.insert_context_field("locationId1", location_id1);
                notice.insert_context_field("locationId2", location_id2);
                notice.insert_context_field("startPickupDropOffWindow1", time_value(start_a));
                notice.insert_context_field("startPickupDropOffWindow2", time_value(start_b));
                notice.insert_context_field("stopSequence1", stop_time_a.stop_sequence);
                notice.insert_context_field("stopSequence2", stop_time_b.stop_sequence);
                notice.insert_context_field("tripId", trip_id_value.as_str());
                notice.field_order = vec![
                    "endPickupDropOffWindow1".into(),
                    "endPickupDropOffWindow2".into(),
                    "locationId1".into(),
                    "locationId2".into(),
                    "startPickupDropOffWindow1".into(),
                    "startPickupDropOffWindow2".into(),
                    "stopSequence1".into(),
                    "stopSequence2".into(),
                    "tripId".into(),
                ];
                notices.push(notice);
            }
        }
    }
    notices.count_many_without_storing(
        CODE_OVERLAPPING_ZONE_AND_WINDOW,
        NoticeSeverity::Error,
        overlaps.saturating_sub(limit),
    );
}

fn should_skip_pair(a: &StopTime, b: &StopTime) -> bool {
    if has_unknown_type(a) || has_unknown_type(b) {
        return true;
    }

    let pickup_match = a.pickup_type == b.pickup_type;
    let drop_off_match = a.drop_off_type == b.drop_off_type;
    !pickup_match && !drop_off_match
}

fn has_unknown_type(stop_time: &StopTime) -> bool {
    matches!(stop_time.pickup_type, Some(PickupDropOffType::Other))
        || matches!(stop_time.drop_off_type, Some(PickupDropOffType::Other))
}

fn windows_overlap(
    start_a: gtfs_guru_model::GtfsTime,
    end_a: gtfs_guru_model::GtfsTime,
    start_b: gtfs_guru_model::GtfsTime,
    end_b: gtfs_guru_model::GtfsTime,
) -> bool {
    start_a.total_seconds() < end_b.total_seconds()
        && end_a.total_seconds() > start_b.total_seconds()
}

fn time_value(value: gtfs_guru_model::GtfsTime) -> String {
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{GtfsTime, PickupDropOffType, StopTime};

    #[test]
    fn detects_overlapping_windows_for_same_location() {
        let _guard = crate::validation_context::set_thorough_mode_enabled(true);
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_sequence".into(),
                "location_id".into(),
                "start_pickup_drop_off_window".into(),
                "end_pickup_drop_off_window".into(),
                "pickup_type".into(),
                "drop_off_type".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 1,
                    location_id: Some(feed.pool.intern("L1")),
                    start_pickup_drop_off_window: Some(GtfsTime::from_seconds(3600)),
                    end_pickup_drop_off_window: Some(GtfsTime::from_seconds(7200)),
                    pickup_type: Some(PickupDropOffType::Regular),
                    drop_off_type: Some(PickupDropOffType::Regular),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 2,
                    location_id: Some(feed.pool.intern("L1")),
                    start_pickup_drop_off_window: Some(GtfsTime::from_seconds(7000)), // Overlaps
                    end_pickup_drop_off_window: Some(GtfsTime::from_seconds(10000)),
                    pickup_type: Some(PickupDropOffType::Regular),
                    drop_off_type: Some(PickupDropOffType::Regular),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();

        let mut notices = NoticeContainer::new();
        OverlappingPickupDropOffZoneValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices.iter().next().unwrap().code,
            CODE_OVERLAPPING_ZONE_AND_WINDOW
        );
    }

    #[test]
    fn passes_when_no_temporal_overlap() {
        let _guard = crate::validation_context::set_thorough_mode_enabled(true);
        let mut feed = GtfsFeed::default();
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_sequence".into(),
                "location_id".into(),
                "start_pickup_drop_off_window".into(),
                "end_pickup_drop_off_window".into(),
                "pickup_type".into(),
                "drop_off_type".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 1,
                    location_id: Some(feed.pool.intern("L1")),
                    start_pickup_drop_off_window: Some(GtfsTime::from_seconds(3600)),
                    end_pickup_drop_off_window: Some(GtfsTime::from_seconds(7200)),
                    pickup_type: Some(PickupDropOffType::Regular),
                    drop_off_type: Some(PickupDropOffType::Regular),
                    ..Default::default()
                },
                StopTime {
                    trip_id: feed.pool.intern("T1"),
                    stop_sequence: 2,
                    location_id: Some(feed.pool.intern("L1")),
                    start_pickup_drop_off_window: Some(GtfsTime::from_seconds(7200)), // Starts at end
                    end_pickup_drop_off_window: Some(GtfsTime::from_seconds(10000)),
                    pickup_type: Some(PickupDropOffType::Regular),
                    drop_off_type: Some(PickupDropOffType::Regular),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();

        let mut notices = NoticeContainer::new();
        OverlappingPickupDropOffZoneValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn compares_rows_of_one_trip_only() {
        let _guard = crate::validation_context::set_thorough_mode_enabled(true);
        let mut feed = GtfsFeed::default();
        let row = |trip_id: &str, stop_sequence| StopTime {
            trip_id: feed.pool.intern(trip_id),
            stop_sequence,
            location_id: Some(feed.pool.intern("L1")),
            start_pickup_drop_off_window: Some(GtfsTime::from_seconds(3600)),
            end_pickup_drop_off_window: Some(GtfsTime::from_seconds(7200)),
            ..Default::default()
        };
        let rows = vec![
            row("T1", 1),
            row("T1", 2),
            row("T2", 1),
            row("", 1),
            row("", 2),
            row("T3", 1),
            row("T3", 2),
        ];
        feed.stop_times = CsvTable {
            headers: Vec::new(),
            row_numbers: (2..2 + rows.len() as u64).collect(),
            rows,
        }
        .into();

        let mut notices = NoticeContainer::new();
        OverlappingPickupDropOffZoneValidator.validate(&feed, &mut notices);

        let trip_ids: Vec<_> = notices.iter().map(|n| &n.context["tripId"]).collect();
        assert_eq!(trip_ids, ["T1", "T3"]);
    }

    #[test]
    fn counts_overlaps_past_the_limit() {
        let _guard = crate::validation_context::set_thorough_mode_enabled(true);
        let mut feed = GtfsFeed::default();
        let row = |stop_sequence| StopTime {
            trip_id: feed.pool.intern("T1"),
            stop_sequence,
            location_id: Some(feed.pool.intern("L1")),
            start_pickup_drop_off_window: Some(GtfsTime::from_seconds(3600)),
            end_pickup_drop_off_window: Some(GtfsTime::from_seconds(7200)),
            ..Default::default()
        };
        feed.stop_times = CsvTable {
            headers: Vec::new(),
            rows: (1..=4).map(row).collect(),
            row_numbers: vec![2, 3, 4, 5],
        }
        .into();

        let pairs = [(1, 2), (1, 3), (1, 4), (2, 3), (2, 4), (3, 4)];
        for (limit, kept) in [(None, 6), (Some(4), 4), (Some(0), 0)] {
            let _limit = crate::set_notice_group_limit(limit);
            let mut notices = NoticeContainer::new();
            OverlappingPickupDropOffZoneValidator.validate(&feed, &mut notices);

            let found: Vec<_> = notices
                .iter()
                .map(|notice| {
                    let number = |field: &str| notice.context[field].as_u64().unwrap();
                    (number("stopSequence1"), number("stopSequence2"))
                })
                .collect();
            assert_eq!(found, pairs[..kept]);
            assert_eq!(notices.total_len(), pairs.len());
        }
    }
}

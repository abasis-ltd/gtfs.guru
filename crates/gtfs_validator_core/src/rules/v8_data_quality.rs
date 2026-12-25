use std::collections::HashMap;

use rustc_hash::FxHashMap;

use super::by_pattern::push_for_trips;
use super::in_order::check_in_order;
use crate::feed::STOP_TIMES_FILE;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{ServiceAvailability, StringId};

#[derive(Debug, Default)]
pub struct ServiceHasNoActiveDayOfTheWeekValidator;

impl Validator for ServiceHasNoActiveDayOfTheWeekValidator {
    fn name(&self) -> &'static str {
        "service_has_no_active_day_of_the_week"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let Some(calendar) = &feed.calendar else {
            return;
        };
        for (index, service) in calendar.rows.iter().enumerate() {
            if service.service_id.0 == 0
                || ![
                    service.monday,
                    service.tuesday,
                    service.wednesday,
                    service.thursday,
                    service.friday,
                    service.saturday,
                    service.sunday,
                ]
                .iter()
                .all(|day| *day == ServiceAvailability::Unavailable)
            {
                continue;
            }
            let mut notice = ValidationNotice::new(
                "service_has_no_active_day_of_the_week",
                NoticeSeverity::Warning,
                "service is not active on any day of the week",
            );
            notice.insert_context_field("csvRowNumber", calendar.row_number(index));
            notice
                .insert_context_field("serviceId", feed.pool.resolve(service.service_id).as_str());
            notice.field_order = vec!["csvRowNumber".into(), "serviceId".into()];
            notices.push(notice);
        }
    }
}

#[derive(Debug, Default)]
pub struct UnsortedStopTimesValidator;

impl Validator for UnsortedStopTimesValidator {
    fn name(&self) -> &'static str {
        "unsorted_stop_times"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        // Invalid rows are omitted from the typed table. Treating those gaps as
        // physical disorder creates a false `unsorted_stop_times` notice and a
        // sort cannot repair the underlying parse error.
        if feed.table_has_errors(STOP_TIMES_FILE) {
            return;
        }

        // Canonical StopTimesTripBlockOrderValidator emits from a Java HashMap
        // keyed by trip_id and filled in file order. A trip is in order when
        // its rows follow each other, without so much as an empty one between
        // them, and their stop_sequence always grows.
        let patterns = feed.stop_times.patterns();
        push_for_trips(feed, notices, |trip| {
            let row_numbers = &patterns.scattered(trip.trip_id)?.row_numbers;
            Some(move || {
                let mut notice = ValidationNotice::new(
                    "unsorted_stop_times",
                    NoticeSeverity::Info,
                    "stop times for a trip are unsorted or non-contiguous in the file",
                );
                notice.insert_context_field("tripId", feed.pool.resolve(trip.trip_id).as_str());
                notice.insert_context_field("startCsvRowNumber", row_numbers.iter().min());
                notice.insert_context_field("endCsvRowNumber", row_numbers.iter().max());
                notice.field_order = vec![
                    "tripId".into(),
                    "startCsvRowNumber".into(),
                    "endCsvRowNumber".into(),
                ];
                notice
            })
        });
    }
}

#[derive(Debug, Default)]
pub struct TripHeadsignMatchesIntermediateStopValidator;

impl Validator for TripHeadsignMatchesIntermediateStopValidator {
    fn name(&self) -> &'static str {
        "trip_headsign_matches_intermediate_stop"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        // Names that only differ in case have the same number.
        let mut numbers = HashMap::new();
        let mut names = FxHashMap::default();
        for stop in &feed.stops.rows {
            let next = numbers.len() as u32;
            let number = stop
                .stop_name
                .as_ref()
                .map(|name| *numbers.entry(name.to_lowercase()).or_insert(next));
            // The last row wins for a duplicated stop_id, blank or not.
            names.insert(stop.stop_id, number);
        }
        let name_of = |stop_id: StringId| names.get(&stop_id).copied().flatten();

        // A bit for each name before the last stop, though many names share
        // one. Few trips have that of their headsign, and only those are read.
        let bit = |name: u32| 1_u64 << (name % 64);
        let patterns = feed.stop_times.patterns();
        let earlier_names = patterns.map(|trip| match trip.rows {
            [first, .., last] if first.stop_id != last.stop_id => {
                let earlier = &trip.rows[..trip.rows.len() - 1];
                let names = earlier.iter().filter_map(|row| name_of(row.stop_id));
                names.fold(0, |bits, name| bits | bit(name))
            }
            // Circular trips are skipped (canonical v9 TripHeadsignValidator).
            _ => 0,
        });
        check_in_order(&feed.trips.rows, notices, |trip_index, trip, notices| {
            let Some(headsign) = trip
                .trip_headsign
                .as_ref()
                .filter(|value| !value.is_empty())
            else {
                return;
            };
            let Some(&name) = numbers.get(&headsign.to_lowercase()) else {
                return;
            };
            let Some(run) = patterns.trip(trip.trip_id) else {
                return;
            };
            if earlier_names[run.pattern as usize] & bit(name) == 0 {
                return;
            }
            let mut buffer = Vec::new();
            let Some((last, earlier)) = patterns.read(run, &mut buffer).rows.split_last() else {
                return;
            };
            for stop_time in earlier {
                if name_of(stop_time.stop_id) != Some(name) {
                    continue;
                }
                let mut notice = ValidationNotice::new(
                    "trip_headsign_matches_intermediate_stop",
                    NoticeSeverity::Info,
                    "trip_headsign matches an intermediate stop rather than the final stop",
                );
                notice.insert_context_field("csvRowNumber", feed.trips.row_number(trip_index));
                notice.insert_context_field("tripId", feed.pool.resolve(trip.trip_id).as_str());
                notice.insert_context_field("tripHeadsign", headsign.as_str());
                notice
                    .insert_context_field("stopId1", feed.pool.resolve(stop_time.stop_id).as_str());
                notice.insert_context_field("stopSequence", stop_time.stop_sequence);
                notice.insert_context_field("stopId2", feed.pool.resolve(last.stop_id).as_str());
                notice.field_order = vec![
                    "csvRowNumber".into(),
                    "tripId".into(),
                    "tripHeadsign".into(),
                    "stopId1".into(),
                    "stopSequence".into(),
                    "stopId2".into(),
                ];
                notices.push(notice);
            }
        });
    }
}

#[derive(Debug, Default)]
pub struct TripWithShapeDistTraveledButNoShapeDistancesValidator;

impl Validator for TripWithShapeDistTraveledButNoShapeDistancesValidator {
    fn name(&self) -> &'static str {
        "trip_with_shape_dist_traveled_but_no_shape_distances"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if !feed
            .stop_times
            .headers()
            .iter()
            .any(|header| header.eq_ignore_ascii_case("shape_dist_traveled"))
        {
            return;
        }
        let Some(shapes) = &feed.shapes else {
            return;
        };
        let mut shape_completeness: FxHashMap<_, (usize, usize)> = FxHashMap::default();
        for line in shapes.packed().lines() {
            let with_distance = (0..line.len()).filter(|&at| line.distance(at).is_some());
            shape_completeness.insert(line.shape_id(), (line.len(), with_distance.count()));
        }
        // Canonical order: `byTripIdAsMap()`, a Java HashMap keyed by trip_id;
        // the first stop time with a distance is taken in stop_sequence order.
        let patterns = feed.stop_times.patterns();
        let first_with_distance = patterns.map(|trip| {
            let mut distances = trip.rows.iter().map(|row| row.shape_dist_traveled);
            distances.position(|distance| distance.is_some())
        });
        push_for_trips(feed, notices, |trip| {
            let first_with_distance = first_with_distance[trip.pattern as usize]?;
            // The first row wins for a duplicated trip_id, as in the canonical index.
            let trip_index = feed.trips.position(trip.trip_id)?;
            let shape_id = feed.trips.rows[trip_index].shape_id?;
            let (total, with_distance) = shape_completeness.get(&shape_id)?;
            (shape_id.0 != 0 && total != with_distance).then_some(move || {
                let mut notice = ValidationNotice::new(
                    "trip_with_shape_dist_traveled_but_no_shape_distances",
                    NoticeSeverity::Info,
                    "stop times contain shape distances but the referenced shape is incomplete",
                );
                notice.insert_context_field("tripCsvRowNumber", feed.trips.row_number(trip_index));
                notice.insert_context_field("tripId", feed.pool.resolve(trip.trip_id).as_str());
                notice.insert_context_field("shapeId", feed.pool.resolve(shape_id).as_str());
                let mut buffer = Vec::new();
                let row_number = patterns
                    .read(trip, &mut buffer)
                    .row_number(first_with_distance);
                notice.insert_context_field("stopTimeCsvRowNumber", row_number);
                notice.field_order = vec![
                    "tripCsvRowNumber".into(),
                    "tripId".into(),
                    "shapeId".into(),
                    "stopTimeCsvRowNumber".into(),
                ];
                notice
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape_lines::Shapes;
    use crate::{CsvTable, TableStatus};
    use gtfs_guru_model::{Calendar, GtfsDate, Shape, Stop, StopTime, Trip};

    #[test]
    fn detects_service_without_active_weekday() {
        let mut feed = GtfsFeed::default();
        feed.calendar = Some(CsvTable {
            headers: vec!["service_id".into()],
            rows: vec![Calendar {
                service_id: feed.pool.intern("SVC"),
                start_date: GtfsDate::parse("20260101").unwrap(),
                end_date: GtfsDate::parse("20260131").unwrap(),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });
        let mut notices = NoticeContainer::new();
        ServiceHasNoActiveDayOfTheWeekValidator.validate(&feed, &mut notices);
        assert_eq!(
            notices.iter().next().unwrap().code,
            "service_has_no_active_day_of_the_week"
        );
    }

    /// Trips from their row number, trip_id and stop_sequence, with what is
    /// reported about each.
    fn unsorted(rows: &[(u64, &str, u32)], status: TableStatus) -> Vec<(String, u64, u64)> {
        let mut feed = GtfsFeed::default();
        let stop_time = |&(_, trip_id, stop_sequence): &(_, &str, _)| StopTime {
            trip_id: feed.pool.intern(trip_id),
            stop_sequence,
            ..Default::default()
        };
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_sequence".into()],
            rows: rows.iter().map(stop_time).collect(),
            row_numbers: rows.iter().map(|&(number, ..)| number).collect(),
        }
        .into();
        feed.table_statuses.insert(STOP_TIMES_FILE, status);

        let mut notices = NoticeContainer::new();
        UnsortedStopTimesValidator.validate(&feed, &mut notices);
        let mut found: Vec<_> = notices
            .iter()
            .map(|notice| {
                assert_eq!(notice.code, "unsorted_stop_times");
                let row = |field| notice.context[field].as_u64().unwrap();
                let trip_id = notice.context["tripId"].as_str().unwrap();
                (
                    trip_id.to_string(),
                    row("startCsvRowNumber"),
                    row("endCsvRowNumber"),
                )
            })
            .collect();
        found.sort_by_key(|&(_, start, _)| start);
        found
    }

    #[test]
    fn detects_unsorted_stop_times() {
        let rows = [
            (3, "sorted", 4),
            (4, "sorted", 5),
            (5, "sorted", 9),
            (6, "backwards", 2),
            (7, "backwards", 1),
            (8, "repeated", 1),
            (9, "repeated", 1),
            (10, "in pieces", 1),
            (11, "single", 1),
            (12, "in pieces", 2),
            // Nothing is in row 14.
            (13, "with a gap", 1),
            (15, "with a gap", 2),
            (16, "around a row without an id", 1),
            (17, "", 2),
            (18, "around a row without an id", 3),
            (19, "", 2),
            (20, "", 1),
            // The end comes first.
            (21, "mixed", 3),
            (22, "sorted too", 1),
            (23, "sorted too", 2),
            (24, "mixed", 1),
            (25, "mixed", 2),
        ];
        let expected = [
            ("backwards", 6, 7),
            ("repeated", 8, 9),
            ("in pieces", 10, 12),
            ("with a gap", 13, 15),
            ("around a row without an id", 16, 18),
            ("mixed", 21, 25),
        ];
        assert_eq!(
            unsorted(&rows, TableStatus::Ok),
            expected.map(|(trip_id, start, end)| (trip_id.to_string(), start, end))
        );
        assert_eq!(unsorted(&rows, TableStatus::ParseError), []);
    }

    /// Row number in trips.txt, stopId1, stopSequence and stopId2 of the
    /// notices for trips that all have the same stop times.
    fn matches(
        stops: &[(&str, Option<&str>)],
        stop_times: &[(&str, u32)],
        headsigns: &[&str],
    ) -> Vec<(u64, String, u64, String)> {
        let mut feed = GtfsFeed::default();
        let stop = |&(stop_id, name): &(&str, Option<&str>)| Stop {
            stop_id: feed.pool.intern(stop_id),
            stop_name: name.map(Into::into),
            ..Default::default()
        };
        feed.stops = CsvTable {
            rows: stops.iter().map(stop).collect(),
            ..Default::default()
        }
        .into();
        let trip = |(index, &headsign): (usize, &&str)| Trip {
            trip_id: feed.pool.intern(&format!("T{index}")),
            trip_headsign: Some(headsign.into()),
            ..Default::default()
        };
        feed.trips = CsvTable {
            rows: headsigns.iter().enumerate().map(trip).collect(),
            ..Default::default()
        }
        .into();
        let mut rows = Vec::new();
        for trip in &feed.trips.rows {
            rows.extend(stop_times.iter().map(|&(stop_id, stop_sequence)| StopTime {
                trip_id: trip.trip_id,
                stop_id: feed.pool.intern(stop_id),
                stop_sequence,
                ..Default::default()
            }));
        }
        feed.stop_times = CsvTable {
            rows,
            ..Default::default()
        }
        .into();

        let mut notices = NoticeContainer::new();
        TripHeadsignMatchesIntermediateStopValidator.validate(&feed, &mut notices);
        notices
            .iter()
            .map(|notice| {
                let text = |field| notice.context[field].as_str().unwrap().to_string();
                let number = |field| notice.context[field].as_u64().unwrap();
                (
                    number("csvRowNumber"),
                    text("stopId1"),
                    number("stopSequence"),
                    text("stopId2"),
                )
            })
            .collect()
    }

    #[test]
    fn compares_the_headsign_of_each_trip_with_earlier_stops() {
        let stops = [
            ("A", Some("Harbour")),
            ("B", Some("Mus\u{e9}e")),
            ("C", Some("HARBOUR")),
            ("D", Some("Airport")),
            // The last row of a repeated stop_id counts.
            ("E", Some("Mus\u{e9}e")),
            ("E", None),
            ("", Some("Depot")),
        ];
        // The trip starts at A and ends at D.
        let stop_times = [("D", 9), ("A", 1), ("B", 2), ("C", 3), ("E", 4), ("", 5)];
        let headsigns = [
            "harbour",
            "Airport",
            "MUS\u{e9}E",
            "MUS\u{c9}E",
            "",
            "Elsewhere",
            "depot",
        ];
        let found = [
            (2, "A", 1),
            (2, "C", 3),
            (4, "B", 2),
            (5, "B", 2),
            (8, "", 5),
        ];
        assert_eq!(
            matches(&stops, &stop_times, &headsigns),
            found.map(|(row, stop_id, stop_sequence)| (
                row,
                stop_id.to_string(),
                stop_sequence,
                "D".to_string()
            ))
        );

        // A loop has no last stop, and a single stop none before it.
        let headsigns = ["Harbour"];
        assert_eq!(
            matches(&stops, &[("A", 1), ("C", 2), ("A", 3)], &headsigns),
            []
        );
        assert_eq!(matches(&stops, &[("A", 1)], &headsigns), []);
    }

    #[test]
    fn tells_many_stop_names_apart() {
        let names: Vec<String> = (0..200).map(|n| format!("Stop {n}")).collect();
        let stops: Vec<_> = names
            .iter()
            .map(|name| (name.as_str(), Some(name.as_str())))
            .collect();
        let headsigns: Vec<_> = names.iter().map(String::as_str).collect();
        let stop_times = [("Stop 70", 1), ("Stop 7", 2), ("Stop 199", 3)];
        let rows: Vec<_> = matches(&stops, &stop_times, &headsigns)
            .into_iter()
            .map(|(row, ..)| row)
            .collect();
        assert_eq!(rows, [9, 72]);
    }

    #[test]
    fn finds_trips_with_distances_that_their_shape_lacks() {
        let mut feed = GtfsFeed::default();
        let id = |id: &str| feed.pool.intern(id);
        let trips = [
            ("T1", "half"),
            ("T2", "complete"),
            ("T3", "none"),
            ("T4", "unknown"),
            ("T5", ""),
            // The first row of a repeated trip_id counts.
            ("T2", "none"),
            ("T3", "complete"),
        ];
        let shape_points = [
            ("half", Some(0.0)),
            ("half", None),
            ("complete", Some(0.0)),
            ("none", None),
            ("", None),
        ];
        // All trips but the last have the same rows, the last one first.
        let stop_times = [(9, Some(5.0)), (1, None), (2, Some(1.0)), (3, Some(2.0))];
        let mut rows = Vec::new();
        for trip_id in ["T1", "T2", "T3", "T4", "T5", "not in trips.txt"] {
            rows.extend(
                stop_times.map(|(stop_sequence, shape_dist_traveled)| StopTime {
                    trip_id: id(trip_id),
                    stop_sequence,
                    shape_dist_traveled,
                    ..Default::default()
                }),
            );
        }
        let trip = |(trip_id, shape_id)| Trip {
            trip_id: id(trip_id),
            shape_id: Some(id(shape_id)),
            ..Default::default()
        };
        let shape = |(shape_id, shape_dist_traveled)| Shape {
            shape_id: id(shape_id),
            shape_dist_traveled,
            ..Default::default()
        };
        feed.trips = CsvTable {
            rows: trips.map(trip).to_vec(),
            ..Default::default()
        }
        .into();
        feed.shapes = Some(
            CsvTable {
                rows: shape_points.map(shape).to_vec(),
                ..Default::default()
            }
            .into(),
        );
        feed.stop_times = CsvTable {
            headers: vec!["Shape_Dist_Traveled".into()],
            rows,
            ..Default::default()
        }
        .into();

        let mut notices = NoticeContainer::new();
        TripWithShapeDistTraveledButNoShapeDistancesValidator.validate(&feed, &mut notices);
        let mut found: Vec<_> = notices
            .iter()
            .map(|notice| {
                let text = |field| notice.context[field].as_str().unwrap();
                let number = |field| notice.context[field].as_u64().unwrap();
                (
                    number("tripCsvRowNumber"),
                    text("tripId"),
                    text("shapeId"),
                    number("stopTimeCsvRowNumber"),
                )
            })
            .collect();
        found.sort_unstable();
        assert_eq!(found, [(2, "T1", "half", 4), (4, "T3", "none", 12)]);
    }

    #[test]
    fn detects_headsign_and_incomplete_shape_distances() {
        let mut feed = GtfsFeed::default();
        let trip_id = feed.pool.intern("T1");
        let shape_id = feed.pool.intern("SH1");
        let stop_1 = feed.pool.intern("S1");
        let stop_2 = feed.pool.intern("S2");
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "trip_headsign".into(), "shape_id".into()],
            rows: vec![Trip {
                trip_id,
                trip_headsign: Some("Downtown".into()),
                shape_id: Some(shape_id),
                ..Default::default()
            }],
            row_numbers: vec![2],
        }
        .into();
        feed.stops.rows = vec![
            Stop {
                stop_id: stop_1,
                stop_name: Some("Downtown".into()),
                ..Default::default()
            },
            Stop {
                stop_id: stop_2,
                stop_name: Some("Terminus".into()),
                ..Default::default()
            },
        ];
        feed.stop_times = CsvTable {
            headers: vec![
                "trip_id".into(),
                "stop_id".into(),
                "stop_sequence".into(),
                "shape_dist_traveled".into(),
            ],
            rows: vec![
                StopTime {
                    trip_id,
                    stop_id: stop_1,
                    stop_sequence: 1,
                    shape_dist_traveled: Some(0.0),
                    ..Default::default()
                },
                StopTime {
                    trip_id,
                    stop_id: stop_2,
                    stop_sequence: 2,
                    shape_dist_traveled: Some(10.0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.shapes = Some(Shapes::from(CsvTable {
            headers: vec!["shape_id".into(), "shape_dist_traveled".into()],
            rows: vec![Shape {
                shape_id,
                shape_pt_sequence: 1,
                shape_dist_traveled: None,
                ..Default::default()
            }],
            row_numbers: vec![2],
        }));

        let mut notices = NoticeContainer::new();
        TripHeadsignMatchesIntermediateStopValidator.validate(&feed, &mut notices);
        TripWithShapeDistTraveledButNoShapeDistancesValidator.validate(&feed, &mut notices);

        assert!(notices
            .iter()
            .any(|notice| notice.code == "trip_headsign_matches_intermediate_stop"));
        assert!(notices.iter().any(|notice| {
            notice.code == "trip_with_shape_dist_traveled_but_no_shape_distances"
        }));
    }

    #[test]
    fn headsign_check_continues_after_a_circular_trip() {
        let mut feed = GtfsFeed::default();
        let (loop_trip, line_trip) = (feed.pool.intern("LOOP"), feed.pool.intern("LINE"));
        let (stop_1, stop_2, stop_3) = (
            feed.pool.intern("S1"),
            feed.pool.intern("S2"),
            feed.pool.intern("S3"),
        );
        feed.trips = CsvTable {
            headers: vec!["trip_id".into(), "trip_headsign".into()],
            rows: vec![
                Trip {
                    trip_id: loop_trip,
                    trip_headsign: Some("Middle".into()),
                    ..Default::default()
                },
                Trip {
                    trip_id: line_trip,
                    trip_headsign: Some("Middle".into()),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.stops.rows = [(stop_1, "Start"), (stop_2, "Middle"), (stop_3, "End")]
            .into_iter()
            .map(|(stop_id, name)| Stop {
                stop_id,
                stop_name: Some(name.into()),
                ..Default::default()
            })
            .collect();
        let stop_time = |trip_id, stop_id, stop_sequence| StopTime {
            trip_id,
            stop_id,
            stop_sequence,
            ..Default::default()
        };
        feed.stop_times = CsvTable {
            headers: vec!["trip_id".into(), "stop_id".into(), "stop_sequence".into()],
            rows: vec![
                stop_time(loop_trip, stop_1, 1),
                stop_time(loop_trip, stop_2, 2),
                stop_time(loop_trip, stop_1, 3),
                stop_time(line_trip, stop_1, 1),
                stop_time(line_trip, stop_2, 2),
                stop_time(line_trip, stop_3, 3),
            ],
            row_numbers: (2..8).collect(),
        }
        .into();

        let mut notices = NoticeContainer::new();
        TripHeadsignMatchesIntermediateStopValidator.validate(&feed, &mut notices);

        let notices = notices.into_vec();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].context["tripId"], serde_json::json!("LINE"));
    }
}

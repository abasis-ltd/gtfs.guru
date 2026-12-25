use std::cell::OnceCell;

use rustc_hash::FxHashMap;

use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{LocationType, StringId};

const CODE_TRANSFER_WITH_INVALID_TRIP_AND_ROUTE: &str = "transfer_with_invalid_trip_and_route";
const CODE_TRANSFER_WITH_INVALID_TRIP_AND_STOP: &str = "transfer_with_invalid_trip_and_stop";

#[derive(Debug, Default)]
pub struct TransfersTripReferenceValidator;

impl Validator for TransfersTripReferenceValidator {
    fn name(&self) -> &'static str {
        "transfers_trip_reference"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(crate::feed::STOP_TIMES_FILE) {
            return;
        }
        let Some(transfers) = &feed.transfers else {
            return;
        };

        // Only filled for a transfer that names both a trip and a station.
        let child_stops = OnceCell::new();
        for (index, transfer) in transfers.rows.iter().enumerate() {
            let row_number = transfers.row_number(index);
            for side in [TransferSide::From, TransferSide::To] {
                validate_trip_side(transfer, side, &child_stops, row_number, notices, feed);
            }
        }
    }
}

/// The stops of every station, by its stop_id.
type ChildStops = FxHashMap<StringId, Vec<StringId>>;

fn find_child_stops(feed: &GtfsFeed) -> ChildStops {
    let mut child_stops = ChildStops::default();
    for stop in feed.stops.rows.iter().filter(|stop| stop.stop_id.0 != 0) {
        if let Some(station) = stop.parent_station.filter(|id| id.0 != 0) {
            child_stops.entry(station).or_default().push(stop.stop_id);
        }
    }
    child_stops
}

#[derive(Debug, Clone, Copy)]
enum TransferSide {
    From,
    To,
}

impl TransferSide {
    fn trip_id(&self, transfer: &gtfs_guru_model::Transfer) -> Option<gtfs_guru_model::StringId> {
        match self {
            TransferSide::From => transfer.from_trip_id,
            TransferSide::To => transfer.to_trip_id,
        }
    }

    fn route_id(&self, transfer: &gtfs_guru_model::Transfer) -> Option<gtfs_guru_model::StringId> {
        match self {
            TransferSide::From => transfer.from_route_id,
            TransferSide::To => transfer.to_route_id,
        }
    }

    fn stop_id(&self, transfer: &gtfs_guru_model::Transfer) -> Option<gtfs_guru_model::StringId> {
        match self {
            TransferSide::From => transfer.from_stop_id,
            TransferSide::To => transfer.to_stop_id,
        }
    }

    fn route_field_name(&self) -> &'static str {
        match self {
            TransferSide::From => "from_route_id",
            TransferSide::To => "to_route_id",
        }
    }

    fn trip_field_name(&self) -> &'static str {
        match self {
            TransferSide::From => "from_trip_id",
            TransferSide::To => "to_trip_id",
        }
    }

    fn stop_field_name(&self) -> &'static str {
        match self {
            TransferSide::From => "from_stop_id",
            TransferSide::To => "to_stop_id",
        }
    }
}

fn validate_trip_side(
    transfer: &gtfs_guru_model::Transfer,
    side: TransferSide,
    child_stops: &OnceCell<ChildStops>,
    row_number: u64,
    notices: &mut NoticeContainer,
    feed: &GtfsFeed,
) {
    let trip_id = match side.trip_id(transfer).filter(|id| id.0 != 0) {
        Some(trip_id) => trip_id,
        None => return,
    };
    let trip = match feed.trips.last_position(trip_id) {
        Some(position) => &feed.trips.rows[position],
        None => return,
    };

    if let Some(route_id) = side.route_id(transfer).filter(|id| id.0 != 0) {
        if route_id != trip.route_id {
            let expected_route_id = feed.pool.resolve(trip.route_id);
            let route_id_value = feed.pool.resolve(route_id);
            let trip_id_value = feed.pool.resolve(trip_id);
            let mut notice = ValidationNotice::new(
                CODE_TRANSFER_WITH_INVALID_TRIP_AND_ROUTE,
                NoticeSeverity::Error,
                "transfer route_id does not match trip route_id",
            );
            notice.insert_context_field("csvRowNumber", row_number);
            notice.insert_context_field("expectedRouteId", expected_route_id.as_str());
            notice.insert_context_field("routeFieldName", side.route_field_name());
            notice.insert_context_field("routeId", route_id_value.as_str());
            notice.insert_context_field("tripFieldName", side.trip_field_name());
            notice.insert_context_field("tripId", trip_id_value.as_str());
            notice.field_order = vec![
                "csvRowNumber".into(),
                "expectedRouteId".into(),
                "routeFieldName".into(),
                "routeId".into(),
                "tripFieldName".into(),
                "tripId".into(),
            ];
            notices.push(notice);
        }
    }

    let stop_id = match side.stop_id(transfer).filter(|id| id.0 != 0) {
        Some(stop_id) => stop_id,
        None => return,
    };
    let stop = match feed.stops.last_position(stop_id) {
        Some(position) => &feed.stops.rows[position],
        None => return,
    };

    let stop_ids = expand_stop_ids(stop, feed, child_stops);
    if stop_ids.is_empty() {
        return;
    }

    let patterns = feed.stop_times.patterns();
    let has_match = patterns.trip(trip_id).is_some_and(|run| {
        let mut buffer = Vec::new();
        let mut stop_times = patterns.read(run, &mut buffer).rows.iter();
        stop_times.any(|stop_time| stop_ids.contains(&stop_time.stop_id))
    });

    if !has_match {
        let stop_id_value = feed.pool.resolve(stop_id);
        let trip_id_value = feed.pool.resolve(trip_id);
        let mut notice = ValidationNotice::new(
            CODE_TRANSFER_WITH_INVALID_TRIP_AND_STOP,
            NoticeSeverity::Error,
            "transfer stop_id is not included in trip stop_times",
        );
        notice.insert_context_field("csvRowNumber", row_number);
        notice.insert_context_field("stopFieldName", side.stop_field_name());
        notice.insert_context_field("stopId", stop_id_value.as_str());
        notice.insert_context_field("tripFieldName", side.trip_field_name());
        notice.insert_context_field("tripId", trip_id_value.as_str());
        notice.field_order = vec![
            "csvRowNumber".into(),
            "stopFieldName".into(),
            "stopId".into(),
            "tripFieldName".into(),
            "tripId".into(),
        ];
        notices.push(notice);
    }
}

fn expand_stop_ids<'a>(
    stop: &'a gtfs_guru_model::Stop,
    feed: &GtfsFeed,
    child_stops: &'a OnceCell<ChildStops>,
) -> &'a [StringId] {
    let location_type = stop.location_type.unwrap_or(LocationType::StopOrPlatform);
    match location_type {
        LocationType::StopOrPlatform => std::slice::from_ref(&stop.stop_id),
        LocationType::Station => child_stops
            .get_or_init(|| find_child_stops(feed))
            .get(&stop.stop_id)
            .map(Vec::as_slice)
            .unwrap_or_default(),
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{Stop, StopTime, Transfer, Trip};

    #[test]
    fn detects_mismatched_trip_and_route() {
        let mut feed = GtfsFeed::default();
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
        feed.transfers = Some(CsvTable {
            headers: vec![
                "from_stop_id".into(),
                "to_stop_id".into(),
                "from_trip_id".into(),
                "from_route_id".into(),
            ],
            rows: vec![Transfer {
                from_stop_id: Some(feed.pool.intern("S1")),
                to_stop_id: Some(feed.pool.intern("S2")),
                from_trip_id: Some(feed.pool.intern("T1")),
                from_route_id: Some(feed.pool.intern("R2")), // Mismatch
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        TransfersTripReferenceValidator.validate(&feed, &mut notices);

        assert!(notices
            .iter()
            .any(|n| n.code == CODE_TRANSFER_WITH_INVALID_TRIP_AND_ROUTE));
    }

    #[test]
    fn detects_trip_missing_stop() {
        let mut feed = GtfsFeed::default();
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
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S2"),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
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
        feed.transfers = Some(CsvTable {
            headers: vec![
                "from_stop_id".into(),
                "to_stop_id".into(),
                "from_trip_id".into(),
            ],
            rows: vec![Transfer {
                from_stop_id: Some(feed.pool.intern("S2")), // T1 does not stop at S2
                to_stop_id: Some(feed.pool.intern("S1")),
                from_trip_id: Some(feed.pool.intern("T1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        TransfersTripReferenceValidator.validate(&feed, &mut notices);

        assert!(notices
            .iter()
            .any(|n| n.code == CODE_TRANSFER_WITH_INVALID_TRIP_AND_STOP));
        for status in [
            crate::TableStatus::MissingFile,
            crate::TableStatus::ParseError,
        ] {
            feed.table_statuses
                .insert(crate::feed::STOP_TIMES_FILE, status);
            let mut notices = NoticeContainer::new();
            TransfersTripReferenceValidator.validate(&feed, &mut notices);
            assert!(notices.is_empty());
        }
    }

    #[test]
    fn passes_valid_trip_reference() {
        let mut feed = GtfsFeed::default();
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
        feed.stops = CsvTable {
            headers: vec!["stop_id".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S2"),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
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
        feed.transfers = Some(CsvTable {
            headers: vec![
                "from_stop_id".into(),
                "to_stop_id".into(),
                "from_trip_id".into(),
                "from_route_id".into(),
            ],
            rows: vec![Transfer {
                from_stop_id: Some(feed.pool.intern("S1")),
                to_stop_id: Some(feed.pool.intern("S2")),
                from_trip_id: Some(feed.pool.intern("T1")),
                from_route_id: Some(feed.pool.intern("R1")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        TransfersTripReferenceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    /// What is reported when trip T1, which only calls at A, is left at each
    /// of the stops.
    fn reported_stops(stops: Vec<Stop>, mut feed: GtfsFeed) -> Vec<String> {
        let trip_id = feed.pool.intern("T1");
        feed.trips = CsvTable {
            rows: vec![Trip {
                trip_id,
                ..Default::default()
            }],
            ..Default::default()
        }
        .into();
        feed.stop_times = CsvTable {
            rows: vec![StopTime {
                trip_id,
                stop_id: feed.pool.intern("A"),
                ..Default::default()
            }],
            ..Default::default()
        }
        .into();
        feed.transfers = Some(CsvTable {
            rows: stops
                .iter()
                .map(|stop| Transfer {
                    from_stop_id: Some(stop.stop_id),
                    from_trip_id: Some(trip_id),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        feed.stops = CsvTable {
            rows: stops,
            ..Default::default()
        }
        .into();

        let mut notices = NoticeContainer::new();
        TransfersTripReferenceValidator.validate(&feed, &mut notices);
        notices
            .iter()
            .map(|notice| notice.context["stopId"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn a_station_stands_for_its_stops() {
        let feed = GtfsFeed::default();
        let stop = |(id, location_type, parent): (&str, _, &str)| Stop {
            stop_id: feed.pool.intern(id),
            location_type: Some(location_type),
            parent_station: Some(feed.pool.intern(parent)),
            ..Default::default()
        };
        // A belongs to both of the stations it names, and nothing to EMPTY.
        let stops = [
            ("STATION", LocationType::Station, ""),
            ("SECOND", LocationType::Station, ""),
            ("OTHER", LocationType::Station, ""),
            ("EMPTY", LocationType::Station, ""),
            ("A", LocationType::StopOrPlatform, "STATION"),
            ("A", LocationType::StopOrPlatform, "SECOND"),
            ("B", LocationType::StopOrPlatform, "OTHER"),
            ("ENTRANCE", LocationType::EntranceOrExit, "OTHER"),
        ]
        .map(stop)
        .to_vec();
        assert_eq!(reported_stops(stops, feed), ["OTHER", "B"]);
    }

    #[test]
    fn the_last_row_of_a_repeated_stop_counts() {
        let feed = GtfsFeed::default();
        let stop = |(id, location_type): (&str, _)| Stop {
            stop_id: feed.pool.intern(id),
            location_type: Some(location_type),
            ..Default::default()
        };
        let stops = [
            ("STATION", LocationType::StopOrPlatform),
            ("STATION", LocationType::Station),
            ("STOP", LocationType::Station),
            ("STOP", LocationType::StopOrPlatform),
        ]
        .map(stop)
        .to_vec();
        assert_eq!(reported_stops(stops, feed), ["STOP", "STOP"]);
    }

    #[test]
    fn the_last_row_of_a_repeated_trip_counts() {
        let mut feed = GtfsFeed::default();
        let trip_id = feed.pool.intern("T1");
        let [first, last] = ["R1", "R2"].map(|id| feed.pool.intern(id));
        let trip = |route_id| Trip {
            trip_id,
            route_id,
            ..Default::default()
        };
        feed.trips = CsvTable {
            rows: vec![trip(first), trip(last)],
            ..Default::default()
        }
        .into();
        let transfer = |route_id| Transfer {
            to_trip_id: Some(trip_id),
            to_route_id: Some(route_id),
            ..Default::default()
        };
        feed.transfers = Some(CsvTable {
            rows: vec![transfer(first), transfer(last)],
            ..Default::default()
        });

        let mut notices = NoticeContainer::new();
        TransfersTripReferenceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.context["csvRowNumber"], 2);
        assert_eq!(notice.context["expectedRouteId"], "R2");
    }
}

use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};

const CODE_TRANSFER_DISTANCE_TOO_LARGE: &str = "transfer_distance_too_large";
const CODE_TRANSFER_DISTANCE_ABOVE_2_KM: &str = "transfer_distance_above_2_km";
const MAX_DISTANCE_METERS: f64 = 10_000.0;
const INFO_DISTANCE_METERS: f64 = 2_000.0;

#[derive(Debug, Default)]
pub struct TransferDistanceValidator;

impl Validator for TransferDistanceValidator {
    fn name(&self) -> &'static str {
        "transfer_distance"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let Some(transfers) = &feed.transfers else {
            return;
        };
        if !has_transfer_stop_headers(&transfers.headers) {
            return;
        }

        for (index, transfer) in transfers.rows.iter().enumerate() {
            let row_number = transfers.row_number(index);
            let from_stop_id = transfer.from_stop_id.filter(|id| id.0 != 0);
            let to_stop_id = transfer.to_stop_id.filter(|id| id.0 != 0);
            let (Some(from_stop_id), Some(to_stop_id)) = (from_stop_id, to_stop_id) else {
                continue;
            };

            // StopUtil falls back to S2LatLng.CENTER for an unresolved stop.
            let (from_lat, from_lon) =
                stop_or_parent_coords(from_stop_id, feed).unwrap_or_default();
            let (to_lat, to_lon) = stop_or_parent_coords(to_stop_id, feed).unwrap_or_default();
            let distance_meters = point_distance_meters(from_lat, from_lon, to_lat, to_lon);
            let distance_km = distance_meters / 1000.0;

            if distance_meters > MAX_DISTANCE_METERS {
                let from_stop_id_value = feed.pool.resolve(from_stop_id);
                let to_stop_id_value = feed.pool.resolve(to_stop_id);
                notices.push(transfer_distance_notice(
                    CODE_TRANSFER_DISTANCE_TOO_LARGE,
                    NoticeSeverity::Warning,
                    "transfer distance is larger than 10 km",
                    row_number,
                    from_stop_id_value.as_str(),
                    to_stop_id_value.as_str(),
                    distance_km,
                ));
            } else if distance_meters > INFO_DISTANCE_METERS {
                let from_stop_id_value = feed.pool.resolve(from_stop_id);
                let to_stop_id_value = feed.pool.resolve(to_stop_id);
                notices.push(transfer_distance_notice(
                    CODE_TRANSFER_DISTANCE_ABOVE_2_KM,
                    NoticeSeverity::Info,
                    "transfer distance is larger than 2 km",
                    row_number,
                    from_stop_id_value.as_str(),
                    to_stop_id_value.as_str(),
                    distance_km,
                ));
            }
        }
    }
}

fn has_transfer_stop_headers(headers: &[String]) -> bool {
    headers
        .iter()
        .any(|header| header.eq_ignore_ascii_case("from_stop_id"))
        && headers
            .iter()
            .any(|header| header.eq_ignore_ascii_case("to_stop_id"))
}

fn stop_or_parent_coords(
    stop_id: gtfs_guru_model::StringId,
    feed: &GtfsFeed,
) -> Option<(f64, f64)> {
    let mut current = stop_id;
    for _ in 0..3 {
        let stop = &feed.stops.rows[feed.stops.last_position(current)?];
        if let (Some(lat), Some(lon)) = (stop.stop_lat, stop.stop_lon) {
            return Some((lat, lon));
        }
        if let Some(parent_station) = stop.parent_station.filter(|id| id.0 != 0) {
            current = parent_station;
        } else {
            break;
        }
    }
    None
}

fn transfer_distance_notice(
    code: &str,
    severity: NoticeSeverity,
    message: &str,
    row_number: u64,
    from_stop_id: &str,
    to_stop_id: &str,
    distance_km: f64,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(code, severity, message);
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("fromStopId", from_stop_id);
    notice.insert_context_field("toStopId", to_stop_id);
    notice.insert_context_field("distanceKm", distance_km);
    notice.field_order = vec![
        "csvRowNumber".into(),
        "fromStopId".into(),
        "toStopId".into(),
        "distanceKm".into(),
    ];
    notice
}

fn point_distance_meters(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    use super::sphere::{distance_meters_vec, lat_lng_to_vec, LatLng};
    // TransferDistanceValidator calls the S2Point overload.
    distance_meters_vec(
        lat_lng_to_vec(LatLng {
            lat: lat1,
            lon: lon1,
        }),
        lat_lng_to_vec(LatLng {
            lat: lat2,
            lon: lon2,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{Stop, Transfer};

    #[test]
    fn detects_distance_too_large() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_lat".into(), "stop_lon".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    stop_lat: Some(45.0),
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S2"),
                    stop_lat: Some(45.1), // Approx 11km north
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.transfers = Some(CsvTable {
            headers: vec!["from_stop_id".into(), "to_stop_id".into()],
            rows: vec![Transfer {
                from_stop_id: Some(feed.pool.intern("S1")),
                to_stop_id: Some(feed.pool.intern("S2")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        TransferDistanceValidator.validate(&feed, &mut notices);

        assert!(notices
            .iter()
            .any(|n| n.code == CODE_TRANSFER_DISTANCE_TOO_LARGE));
        let transfer = &mut feed.transfers.as_mut().unwrap().rows[0];
        transfer.from_stop_id = Some(feed.pool.intern("missing"));
        let mut notices = NoticeContainer::new();
        TransferDistanceValidator.validate(&feed, &mut notices);
        assert_eq!(
            notices.iter().next().unwrap().code,
            CODE_TRANSFER_DISTANCE_TOO_LARGE
        );
    }

    #[test]
    fn detects_distance_above_2_km() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_lat".into(), "stop_lon".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    stop_lat: Some(45.0),
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S2"),
                    stop_lat: Some(45.02), // Approx 2.2km north
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.transfers = Some(CsvTable {
            headers: vec!["from_stop_id".into(), "to_stop_id".into()],
            rows: vec![Transfer {
                from_stop_id: Some(feed.pool.intern("S1")),
                to_stop_id: Some(feed.pool.intern("S2")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        TransferDistanceValidator.validate(&feed, &mut notices);

        assert!(notices
            .iter()
            .any(|n| n.code == CODE_TRANSFER_DISTANCE_ABOVE_2_KM));
    }

    #[test]
    fn passes_when_short_distance() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec!["stop_id".into(), "stop_lat".into(), "stop_lon".into()],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("S1"),
                    stop_lat: Some(45.0),
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("S2"),
                    stop_lat: Some(45.001), // Approx 111m north
                    stop_lon: Some(0.0),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3],
        }
        .into();
        feed.transfers = Some(CsvTable {
            headers: vec!["from_stop_id".into(), "to_stop_id".into()],
            rows: vec![Transfer {
                from_stop_id: Some(feed.pool.intern("S1")),
                to_stop_id: Some(feed.pool.intern("S2")),
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        TransferDistanceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn a_repeated_stop_id_stands_for_its_last_row() {
        let mut feed = GtfsFeed::default();
        let rows = [("S1", 45.0), ("S2", 45.0), ("S1", 45.02)];
        let rows = rows.map(|(id, lat)| Stop {
            stop_id: feed.pool.intern(id),
            stop_lat: Some(lat),
            stop_lon: Some(0.0),
            ..Default::default()
        });
        feed.stops = CsvTable {
            rows: rows.to_vec(),
            ..Default::default()
        }
        .into();
        feed.transfers = Some(CsvTable {
            headers: vec!["from_stop_id".into(), "to_stop_id".into()],
            rows: vec![Transfer {
                from_stop_id: Some(feed.pool.intern("S1")),
                to_stop_id: Some(feed.pool.intern("S2")),
                ..Default::default()
            }],
            ..Default::default()
        });

        let mut notices = NoticeContainer::new();
        TransferDistanceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices.iter().next().unwrap().code,
            CODE_TRANSFER_DISTANCE_ABOVE_2_KM
        );
    }
}

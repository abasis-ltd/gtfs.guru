use crate::feed::{STOPS_FILE, TRANSFERS_FILE};
use crate::table_status::TableStatus;
use crate::{GtfsFeed, KeyedTable, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{Stop, StringId};

const CODE_TRANSFER_WALKING_SPEED_TOO_FAST: &str = "transfer_walking_speed_too_fast";
const FAST_WALKING_SPEED_METERS_PER_SECOND: f64 = 2.0;
/// S2Earth's radius, as used by the canonical validator.
/// Checks whether a transfer requires walking faster than 2 m/s: the
/// straight-line distance between the stops (or their parents) divided by
/// 2 m/s exceeds `min_transfer_time`.
#[derive(Debug, Default)]
pub struct TransferWalkingSpeedValidator;

impl Validator for TransferWalkingSpeedValidator {
    fn name(&self) -> &'static str {
        "transfer_walking_speed"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let Some(transfers) = &feed.transfers else {
            return;
        };
        // Mirrors the canonical shouldCallValidate(): both files present and
        // parsed, and the columns the check reads declared in their headers.
        if feed.table_status(STOPS_FILE) == TableStatus::MissingFile
            || feed.table_has_errors(STOPS_FILE)
            || feed.table_has_errors(TRANSFERS_FILE)
            || !has_column(&transfers.headers, "from_stop_id")
            || !has_column(&transfers.headers, "to_stop_id")
            || !has_column(&transfers.headers, "min_transfer_time")
            || !has_column(&feed.stops.headers, "stop_id")
        {
            return;
        }

        for (index, transfer) in transfers.rows.iter().enumerate() {
            let (Some(from_stop_id), Some(to_stop_id), Some(min_transfer_time)) = (
                transfer.from_stop_id.filter(|id| id.0 != 0),
                transfer.to_stop_id.filter(|id| id.0 != 0),
                transfer.min_transfer_time,
            ) else {
                continue;
            };

            let Some(from) = stop_or_parent_lat_lng(from_stop_id, &feed.stops)
                .filter(|&(lat, lng)| has_valid_coordinates(lat, lng))
            else {
                continue;
            };
            let Some(to) = stop_or_parent_lat_lng(to_stop_id, &feed.stops)
                .filter(|&(lat, lng)| has_valid_coordinates(lat, lng))
            else {
                continue;
            };

            let distance_meters = s2_distance_meters(from, to);
            if distance_meters.is_finite()
                && distance_meters >= 0.0
                && distance_meters / FAST_WALKING_SPEED_METERS_PER_SECOND
                    > f64::from(min_transfer_time)
            {
                notices.push(transfer_walking_speed_too_fast_notice(
                    transfers.row_number(index),
                    &feed.pool.resolve(from_stop_id),
                    &feed.pool.resolve(to_stop_id),
                    min_transfer_time,
                    distance_meters,
                ));
            }
        }
    }
}

fn has_column(headers: &[String], column: &str) -> bool {
    headers.iter().any(|header| header == column)
}

/// Port of `StopUtil.getOptionalStopOrParentLatLng`: the stop's own
/// coordinates, else those of its parent, up to three levels of hierarchy
/// (station, stop, boarding area). `None` when no level has coordinates, so a
/// real (0, 0) is still told apart from missing coordinates.
fn stop_or_parent_lat_lng(stop_id: StringId, stops: &KeyedTable<Stop>) -> Option<(f64, f64)> {
    let mut current = stop_id;
    for _ in 0..3 {
        // The canonical index keeps the first row of a duplicated id.
        let stop = stops.by_id(current)?;
        if let (Some(lat), Some(lng)) = (stop.stop_lat, stop.stop_lon) {
            return Some((lat, lng));
        }
        current = stop.parent_station.filter(|id| id.0 != 0)?;
    }
    None
}

/// `S2LatLng.isValid()` plus the finiteness checks of the canonical validator.
fn has_valid_coordinates(lat: f64, lng: f64) -> bool {
    lat.is_finite() && lng.is_finite() && lat.abs() <= 90.0 && lng.abs() <= 180.0
}

fn s2_distance_meters(from: (f64, f64), to: (f64, f64)) -> f64 {
    super::s2_earth::distance_meters(from.0, from.1, to.0, to.1)
}

fn transfer_walking_speed_too_fast_notice(
    row_number: u64,
    from_stop_id: &str,
    to_stop_id: &str,
    min_transfer_time: u32,
    stop_distance: f64,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_TRANSFER_WALKING_SPEED_TOO_FAST,
        NoticeSeverity::Info,
        "transfer requires walking faster than 2 m/s",
    );
    notice.insert_context_field("csvRowNumber", row_number);
    notice.insert_context_field("fromStopId", from_stop_id);
    notice.insert_context_field("toStopId", to_stop_id);
    notice.insert_context_field("minTransferTime", min_transfer_time);
    notice.insert_context_field("stopDistance", stop_distance);
    notice.field_order = vec![
        "csvRowNumber".into(),
        "fromStopId".into(),
        "toStopId".into(),
        "minTransferTime".into(),
        "stopDistance".into(),
    ];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::Transfer;

    struct StopRow {
        id: &'static str,
        lat: Option<f64>,
        lon: Option<f64>,
        parent: Option<&'static str>,
    }

    fn stop(id: &'static str, lat: f64, lon: f64) -> StopRow {
        StopRow {
            id,
            lat: Some(lat),
            lon: Some(lon),
            parent: None,
        }
    }

    fn feed_with(stops: Vec<StopRow>, transfers: Vec<(&str, &str, Option<u32>)>) -> GtfsFeed {
        let mut feed = GtfsFeed::default();
        let stop_rows: Vec<Stop> = stops
            .iter()
            .map(|row| Stop {
                stop_id: feed.pool.intern(row.id),
                stop_lat: row.lat,
                stop_lon: row.lon,
                parent_station: row.parent.map(|id| feed.pool.intern(id)),
                ..Default::default()
            })
            .collect();
        feed.stops = CsvTable {
            headers: vec![
                "stop_id".into(),
                "stop_lat".into(),
                "stop_lon".into(),
                "parent_station".into(),
            ],
            row_numbers: (2..2 + stop_rows.len() as u64).collect(),
            rows: stop_rows,
        }
        .into();
        let transfer_rows: Vec<Transfer> = transfers
            .iter()
            .map(|(from, to, min)| Transfer {
                from_stop_id: Some(feed.pool.intern(from)),
                to_stop_id: Some(feed.pool.intern(to)),
                transfer_type: Some(gtfs_guru_model::TransferType::MinTime),
                min_transfer_time: *min,
                ..Default::default()
            })
            .collect();
        feed.transfers = Some(CsvTable {
            headers: vec![
                "from_stop_id".into(),
                "to_stop_id".into(),
                "transfer_type".into(),
                "min_transfer_time".into(),
            ],
            row_numbers: (2..2 + transfer_rows.len() as u64).collect(),
            rows: transfer_rows,
        });
        feed
    }

    fn run(feed: &GtfsFeed) -> Vec<ValidationNotice> {
        let mut notices = NoticeContainer::new();
        TransferWalkingSpeedValidator.validate(feed, &mut notices);
        notices.iter().cloned().collect()
    }

    #[test]
    fn detects_transfer_requiring_fast_walk() {
        // 0.009 degrees of latitude is about 1000.75 m: 500.4 s at 2 m/s.
        let feed = feed_with(
            vec![stop("A", 0.0, 0.0), stop("B", 0.009, 0.0)],
            vec![("A", "B", Some(500))],
        );

        let notices = run(&feed);

        assert_eq!(notices.len(), 1);
        let notice = &notices[0];
        assert_eq!(notice.code, CODE_TRANSFER_WALKING_SPEED_TOO_FAST);
        assert_eq!(notice.severity, NoticeSeverity::Info);
        assert_eq!(notice.context["csvRowNumber"], serde_json::json!(2));
        assert_eq!(notice.context["fromStopId"], serde_json::json!("A"));
        assert_eq!(notice.context["toStopId"], serde_json::json!("B"));
        assert_eq!(notice.context["minTransferTime"], serde_json::json!(500));
        let distance = notice.context["stopDistance"].as_f64().unwrap();
        assert!((distance - 1000.75).abs() < 0.01, "{distance}");
    }

    #[test]
    fn passes_transfer_with_enough_time() {
        let feed = feed_with(
            vec![stop("A", 0.0, 0.0), stop("B", 0.009, 0.0)],
            vec![("A", "B", Some(501)), ("A", "A", Some(0))],
        );

        assert!(run(&feed).is_empty());
    }

    #[test]
    fn falls_back_to_parent_coordinates() {
        let feed = feed_with(
            vec![
                stop("S", 0.0, 0.0),
                StopRow {
                    id: "P",
                    lat: None,
                    lon: None,
                    parent: Some("S"),
                },
                stop("B", 0.009, 0.0),
            ],
            vec![("P", "B", Some(60))],
        );

        let notices = run(&feed);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].context["fromStopId"], serde_json::json!("P"));
    }

    #[test]
    fn skips_transfers_without_coordinates_or_time() {
        let feed = feed_with(
            vec![
                StopRow {
                    id: "A",
                    lat: None,
                    lon: None,
                    parent: None,
                },
                stop("B", 0.009, 0.0),
                stop("C", 1.0, 1.0),
            ],
            vec![("A", "B", Some(0)), ("B", "C", None), ("B", "X", Some(0))],
        );

        assert!(run(&feed).is_empty());
    }

    #[test]
    fn skips_when_min_transfer_time_column_is_absent() {
        let mut feed = feed_with(
            vec![stop("A", 0.0, 0.0), stop("B", 1.0, 0.0)],
            vec![("A", "B", Some(0))],
        );
        feed.transfers
            .as_mut()
            .unwrap()
            .headers
            .retain(|header| header != "min_transfer_time");

        assert!(run(&feed).is_empty());
    }

    #[test]
    fn matches_s2_haversine() {
        // One degree of latitude on S2Earth's sphere.
        let distance = s2_distance_meters((0.0, 0.0), (1.0, 0.0));
        assert!(
            (distance - 111_195.101_177_483_93).abs() < 1e-6,
            "{distance}"
        );
    }

    #[test]
    fn a_repeated_stop_id_stands_for_its_first_row() {
        let stops = vec![
            stop("A", 0.0, 0.0),
            stop("A", 0.009, 0.0),
            stop("B", 0.009, 0.0),
        ];
        let feed = feed_with(stops, vec![("A", "B", Some(500))]);

        assert_eq!(run(&feed).len(), 1);
    }
}

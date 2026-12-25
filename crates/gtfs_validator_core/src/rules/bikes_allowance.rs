use std::collections::HashMap;

use crate::id_set::IdSet;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{BikesAllowed, RouteType};

const CODE_MISSING_BIKE_ALLOWANCE: &str = "missing_bike_allowance";

#[derive(Debug, Default)]
pub struct BikesAllowanceValidator;

impl Validator for BikesAllowanceValidator {
    fn name(&self) -> &'static str {
        "bikes_allowance"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let has_bikes_allowed_column = feed.trips.headers.iter().any(|h| h == "bikes_allowed");

        let ferry_routes = || {
            let routes = feed.routes.rows.iter();
            routes.filter(|route| route.route_type == RouteType::Ferry)
        };
        let ferry_ids: IdSet = ferry_routes().map(|route| route.route_id).collect();
        let mut trips_by_route: HashMap<gtfs_guru_model::StringId, Vec<usize>> = HashMap::new();
        for (index, trip) in feed.trips.rows.iter().enumerate() {
            let route_id = trip.route_id;
            if route_id.0 == 0 || !ferry_ids.contains(route_id) {
                continue;
            }
            if has_bikes_allowed_column && has_bike_allowance(trip.bikes_allowed) {
                continue;
            }
            trips_by_route.entry(route_id).or_default().push(index);
        }

        for route in ferry_routes() {
            for &index in trips_by_route.get(&route.route_id).into_iter().flatten() {
                notices.push_with(CODE_MISSING_BIKE_ALLOWANCE, NoticeSeverity::Warning, || {
                    let trip = &feed.trips.rows[index];
                    let mut notice = ValidationNotice::new(
                        CODE_MISSING_BIKE_ALLOWANCE,
                        NoticeSeverity::Warning,
                        "trips should define bikes_allowed",
                    );
                    notice.insert_context_field("csvRowNumber", feed.trips.row_number(index));
                    notice.insert_context_field("routeId", feed.pool.resolve(trip.route_id));
                    notice.insert_context_field("tripId", feed.pool.resolve(trip.trip_id));
                    notice.field_order =
                        vec!["csvRowNumber".into(), "routeId".into(), "tripId".into()];
                    notice
                });
            }
        }
    }
}

fn has_bike_allowance(value: Option<BikesAllowed>) -> bool {
    matches!(
        value,
        Some(BikesAllowed::Allowed | BikesAllowed::NotAllowed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;

    #[test]
    fn emits_notice_for_missing_bike_allowance() {
        let _guard = crate::validation_context::set_thorough_mode_enabled(true);
        let feed = base_feed(RouteType::Ferry, None);

        let mut notices = NoticeContainer::new();
        BikesAllowanceValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, CODE_MISSING_BIKE_ALLOWANCE);
        assert_eq!(context_u64(notice, "csvRowNumber"), 2);
        assert_eq!(context_str(notice, "routeId"), "R1");
        assert_eq!(context_str(notice, "tripId"), "T1");
    }

    #[test]
    fn passes_when_bike_allowance_present() {
        let feed = base_feed(RouteType::Ferry, Some(BikesAllowed::Allowed));

        let mut notices = NoticeContainer::new();
        BikesAllowanceValidator.validate(&feed, &mut notices);

        assert!(notices.is_empty());
    }

    #[test]
    fn ignores_non_ferry_routes() {
        let _guard = crate::validation_context::set_thorough_mode_enabled(true);
        // Create a feed without the bikes_allowed header - non-ferry routes are ignored.
        let mut feed = base_feed(RouteType::Bus, None);
        feed.trips.headers = vec![]; // Remove bikes_allowed header

        let mut notices = NoticeContainer::new();
        BikesAllowanceValidator.validate(&feed, &mut notices);

        assert!(notices.is_empty());
    }

    fn base_feed(route_type: RouteType, bikes_allowed: Option<BikesAllowed>) -> GtfsFeed {
        let mut feed = GtfsFeed::default();
        feed.agency = CsvTable {
            headers: Vec::new(),
            rows: vec![gtfs_guru_model::Agency {
                agency_id: None,
                agency_name: "Agency".into(),
                agency_url: feed.pool.intern("https://example.com"),
                agency_timezone: feed.pool.intern("UTC"),
                agency_lang: None,
                agency_phone: None,
                agency_fare_url: None,
                agency_email: None,
                cemv_support: None,
            }],
            row_numbers: Vec::new(),
        };
        feed.stops = CsvTable {
            headers: Vec::new(),
            rows: vec![gtfs_guru_model::Stop {
                stop_id: feed.pool.intern("STOP1"),
                stop_name: Some("Stop".into()),
                stop_lat: Some(10.0),
                stop_lon: Some(20.0),
                ..Default::default()
            }],
            row_numbers: Vec::new(),
        }
        .into();
        feed.routes = CsvTable {
            headers: Vec::new(),
            rows: vec![gtfs_guru_model::Route {
                route_id: feed.pool.intern("R1"),
                route_short_name: Some("R1".into()),
                route_type,
                ..Default::default()
            }],
            row_numbers: Vec::new(),
        }
        .into();
        feed.trips = CsvTable {
            headers: vec!["bikes_allowed".into()],
            rows: vec![gtfs_guru_model::Trip {
                route_id: feed.pool.intern("R1"),
                service_id: feed.pool.intern("SVC1"),
                trip_id: feed.pool.intern("T1"),
                bikes_allowed,
                ..Default::default()
            }],
            row_numbers: Vec::new(),
        }
        .into();
        feed.stop_times = CsvTable::default().into();
        feed
    }

    fn context_str<'a>(notice: &'a ValidationNotice, key: &str) -> &'a str {
        notice
            .context
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or("")
    }

    fn context_u64(notice: &ValidationNotice, key: &str) -> u64 {
        notice
            .context
            .get(key)
            .and_then(|value| value.as_u64())
            .unwrap_or(0)
    }

    #[test]
    fn reports_the_trips_of_every_ferry_row() {
        let mut feed = base_feed(RouteType::Ferry, None);
        let route = |id: &str, route_type| gtfs_guru_model::Route {
            route_id: feed.pool.intern(id),
            route_type,
            ..Default::default()
        };
        let routes = vec![
            route("R2", RouteType::Ferry),
            route("R1", RouteType::Bus),
            route("R1", RouteType::Ferry),
            route("R3", RouteType::Bus),
            route("R2", RouteType::Ferry),
            route("", RouteType::Ferry),
        ];
        let trip = |route_id: &str, trip_id: &str, bikes_allowed| gtfs_guru_model::Trip {
            route_id: feed.pool.intern(route_id),
            trip_id: feed.pool.intern(trip_id),
            bikes_allowed,
            ..Default::default()
        };
        let trips = vec![
            trip("R1", "T1", None),
            trip("R2", "T2", None),
            trip("R3", "T3", None),
            trip("R1", "T4", Some(BikesAllowed::Allowed)),
            trip("R2", "T5", None),
            trip("", "T6", None),
        ];
        feed.routes.rows = routes;
        feed.trips.rows = trips;

        let mut notices = NoticeContainer::new();
        BikesAllowanceValidator.validate(&feed, &mut notices);

        let trips: Vec<_> = notices.iter().map(|n| context_str(n, "tripId")).collect();
        assert_eq!(trips, ["T2", "T5", "T1", "T2", "T5"]);
    }
}

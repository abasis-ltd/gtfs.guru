use std::collections::{HashMap, HashSet, VecDeque};

use crate::id_set::IdSet;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::StringId;
use gtfs_guru_model::{Bidirectional, LocationType};

const CODE_PATHWAY_UNREACHABLE_LOCATION: &str = "pathway_unreachable_location";

#[derive(Debug, Default)]
pub struct PathwayReachableLocationValidator;

impl Validator for PathwayReachableLocationValidator {
    fn name(&self) -> &'static str {
        "pathway_reachable_location"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let Some(pathways) = &feed.pathways else {
            return;
        };

        let parents: IdSet = feed
            .stops
            .rows
            .iter()
            .filter(|stop| stop.stop_id.0 != 0)
            .filter_map(|stop| stop.parent_station)
            .collect();

        let mut by_from: HashMap<gtfs_guru_model::StringId, Vec<&gtfs_guru_model::Pathway>> =
            HashMap::new();
        let mut by_to: HashMap<gtfs_guru_model::StringId, Vec<&gtfs_guru_model::Pathway>> =
            HashMap::new();
        for pathway in &pathways.rows {
            let from_id = pathway.from_stop_id;
            if from_id.0 != 0 {
                by_from.entry(from_id).or_default().push(pathway);
            }
            let to_id = pathway.to_stop_id;
            if to_id.0 != 0 {
                by_to.entry(to_id).or_default().push(pathway);
            }
        }

        let mut pathway_endpoints: HashSet<gtfs_guru_model::StringId> = HashSet::new();
        pathway_endpoints.extend(by_from.keys().copied());
        pathway_endpoints.extend(by_to.keys().copied());

        let stations_with_pathways = find_stations_with_pathways(&pathway_endpoints, feed);
        if stations_with_pathways.is_empty() {
            return;
        }

        let locations_having_entrances = traverse_pathways(
            SearchDirection::FromEntrances,
            &feed.stops.rows,
            &by_from,
            &by_to,
        );
        let locations_having_exits =
            traverse_pathways(SearchDirection::ToExits, &feed.stops.rows, &by_from, &by_to);

        for location in &feed.stops.rows {
            let stop_id = location.stop_id;
            let Some(last_index) = feed.stops.last_position(stop_id) else {
                continue;
            };
            let Some(station) = including_station(stop_id, feed) else {
                continue;
            };
            let station_id = station.stop_id;
            if station_id.0 == 0 || !stations_with_pathways.contains(&station_id) {
                continue;
            }

            let location_type = location
                .location_type
                .unwrap_or(LocationType::StopOrPlatform);
            let is_platform_without_boarding_areas =
                location_type == LocationType::StopOrPlatform && !parents.contains(stop_id);
            let should_check = location_type == LocationType::GenericNode
                || location_type == LocationType::BoardingArea
                || is_platform_without_boarding_areas;
            if !should_check {
                continue;
            }

            let has_entrance = locations_having_entrances.contains(&stop_id);
            let has_exit = locations_having_exits.contains(&stop_id);
            if !(has_entrance && has_exit) {
                let stop_id_value = feed.pool.resolve(stop_id);
                let parent_station_value = feed
                    .pool
                    .resolve(location.parent_station.unwrap_or(StringId(0)));
                let mut notice = ValidationNotice::new(
                    CODE_PATHWAY_UNREACHABLE_LOCATION,
                    NoticeSeverity::Error,
                    "location is not reachable from entrances or to exits",
                );
                let row_number = feed.stops.row_number(last_index);
                notice.insert_context_field("csvRowNumber", row_number);
                notice.insert_context_field("hasEntrance", has_entrance);
                notice.insert_context_field("hasExit", has_exit);
                notice.insert_context_field("locationType", location_type_value(location_type));
                notice.insert_context_field("parentStation", parent_station_value.as_str());
                notice.insert_context_field("stopId", stop_id_value.as_str());
                notice
                    .insert_context_field("stopName", location.stop_name.as_deref().unwrap_or(""));
                notice.field_order = vec![
                    "csvRowNumber".into(),
                    "hasEntrance".into(),
                    "hasExit".into(),
                    "locationType".into(),
                    "parentStation".into(),
                    "stopId".into(),
                    "stopName".into(),
                ];
                notices.push(notice);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchDirection {
    FromEntrances,
    ToExits,
}

fn including_station(
    stop_id: gtfs_guru_model::StringId,
    feed: &GtfsFeed,
) -> Option<&gtfs_guru_model::Stop> {
    let mut current = stop_id;
    for _ in 0..3 {
        let stop = &feed.stops.rows[feed.stops.last_position(current)?];
        if stop.location_type == Some(LocationType::Station) {
            return Some(stop);
        }
        current = match stop.parent_station.filter(|id| id.0 != 0) {
            Some(parent_id) => parent_id,
            None => break,
        };
    }
    None
}

fn find_stations_with_pathways(
    pathway_endpoints: &HashSet<gtfs_guru_model::StringId>,
    feed: &GtfsFeed,
) -> HashSet<gtfs_guru_model::StringId> {
    let mut stations_with_pathways = HashSet::new();
    for stop_id in pathway_endpoints {
        if let Some(station) = including_station(*stop_id, feed) {
            let station_id = station.stop_id;
            if station_id.0 != 0 {
                stations_with_pathways.insert(station_id);
            }
        }
    }
    stations_with_pathways
}

fn traverse_pathways(
    direction: SearchDirection,
    stops: &[gtfs_guru_model::Stop],
    by_from: &HashMap<gtfs_guru_model::StringId, Vec<&gtfs_guru_model::Pathway>>,
    by_to: &HashMap<gtfs_guru_model::StringId, Vec<&gtfs_guru_model::Pathway>>,
) -> HashSet<gtfs_guru_model::StringId> {
    let mut visited: HashSet<gtfs_guru_model::StringId> = HashSet::new();
    let mut queue: VecDeque<gtfs_guru_model::StringId> = VecDeque::new();

    for stop in stops {
        if stop.location_type == Some(LocationType::EntranceOrExit) {
            let stop_id = stop.stop_id;
            if stop_id.0 == 0 {
                continue;
            }
            if visited.insert(stop_id) {
                queue.push_back(stop_id);
            }
        }
    }

    while let Some(curr) = queue.pop_front() {
        if let Some(pathways) = by_from.get(&curr) {
            for pathway in pathways {
                if direction == SearchDirection::FromEntrances
                    || pathway.is_bidirectional == Bidirectional::Bidirectional
                {
                    maybe_visit(pathway.to_stop_id, &mut visited, &mut queue);
                }
            }
        }
        if let Some(pathways) = by_to.get(&curr) {
            for pathway in pathways {
                if direction == SearchDirection::ToExits
                    || pathway.is_bidirectional == Bidirectional::Bidirectional
                {
                    maybe_visit(pathway.from_stop_id, &mut visited, &mut queue);
                }
            }
        }
    }

    visited
}

fn location_type_value(location_type: LocationType) -> i32 {
    match location_type {
        LocationType::StopOrPlatform => 0,
        LocationType::Station => 1,
        LocationType::EntranceOrExit => 2,
        LocationType::GenericNode => 3,
        LocationType::BoardingArea => 4,
        LocationType::Other => -1,
    }
}

fn maybe_visit(
    stop_id: gtfs_guru_model::StringId,
    visited: &mut HashSet<gtfs_guru_model::StringId>,
    queue: &mut VecDeque<gtfs_guru_model::StringId>,
) {
    if stop_id.0 == 0 {
        return;
    }
    if visited.insert(stop_id) {
        queue.push_back(stop_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CsvTable;
    use gtfs_guru_model::{Bidirectional, LocationType, Pathway, Stop};

    /// Topology taken from the MBTA feed: an entrance reaches a platform
    /// through a generic node, and every hop is spelled out as a pair of
    /// one-way pathways rather than one bidirectional pathway. Reachable both
    /// ways, so nothing is reported.
    ///
    /// The negative stair count mirrors MBTA's downward stairways. It must not
    /// make the pathway row disappear during deserialization, because dropping
    /// those edges produced false one-way reachability failures.
    #[test]
    fn paired_one_way_pathways_reach_the_platform() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec![
                "stop_id".into(),
                "location_type".into(),
                "parent_station".into(),
            ],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("ST1"),
                    location_type: Some(LocationType::Station),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("E1"),
                    location_type: Some(LocationType::EntranceOrExit),
                    parent_station: Some(feed.pool.intern("ST1")),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("N1"),
                    location_type: Some(LocationType::GenericNode),
                    parent_station: Some(feed.pool.intern("ST1")),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("P1"),
                    location_type: Some(LocationType::StopOrPlatform),
                    parent_station: Some(feed.pool.intern("ST1")),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3, 4, 5],
        }
        .into();
        let hop = |from: &str, to: &str, feed: &mut GtfsFeed| Pathway {
            pathway_id: feed.pool.intern(&format!("{from}-{to}")),
            from_stop_id: feed.pool.intern(from),
            to_stop_id: feed.pool.intern(to),
            is_bidirectional: Bidirectional::Unidirectional,
            ..Default::default()
        };
        let rows = vec![
            Pathway {
                stair_count: Some(-34),
                ..hop("E1", "N1", &mut feed)
            },
            hop("N1", "E1", &mut feed),
            hop("N1", "P1", &mut feed),
            hop("P1", "N1", &mut feed),
        ];
        feed.pathways = Some(CsvTable {
            headers: vec![
                "pathway_id".into(),
                "from_stop_id".into(),
                "to_stop_id".into(),
                "is_bidirectional".into(),
            ],
            row_numbers: (2..2 + rows.len() as u64).collect(),
            rows,
        });

        let mut notices = NoticeContainer::new();
        PathwayReachableLocationValidator.validate(&feed, &mut notices);
        let reported: Vec<_> = notices
            .iter()
            .filter(|n| n.code == CODE_PATHWAY_UNREACHABLE_LOCATION)
            .collect();
        assert!(
            reported.is_empty(),
            "platform is reachable both ways, got {reported:?}"
        );
    }

    #[test]
    fn detects_unreachable_location() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec![
                "stop_id".into(),
                "location_type".into(),
                "parent_station".into(),
            ],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("ST1"),
                    location_type: Some(LocationType::Station),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("E1"),
                    location_type: Some(LocationType::EntranceOrExit),
                    parent_station: Some(feed.pool.intern("ST1")),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("P1"),
                    location_type: Some(LocationType::StopOrPlatform),
                    parent_station: Some(feed.pool.intern("ST1")),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3, 4],
        }
        .into();
        // Pathway from E1 to P1, but no way back or to an exit
        feed.pathways = Some(CsvTable {
            headers: vec![
                "pathway_id".into(),
                "from_stop_id".into(),
                "to_stop_id".into(),
                "is_bidirectional".into(),
            ],
            rows: vec![Pathway {
                pathway_id: feed.pool.intern("PW1"),
                from_stop_id: feed.pool.intern("E1"),
                to_stop_id: feed.pool.intern("P1"),
                is_bidirectional: Bidirectional::Unidirectional,
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        PathwayReachableLocationValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 1);
        let notice = notices.iter().next().unwrap();
        assert_eq!(notice.code, CODE_PATHWAY_UNREACHABLE_LOCATION);
        assert_eq!(
            notice.context.get("hasEntrance").unwrap().as_bool(),
            Some(true)
        );
        assert_eq!(
            notice.context.get("hasExit").unwrap().as_bool(),
            Some(false)
        );
    }

    #[test]
    fn passes_reachable_location() {
        let mut feed = GtfsFeed::default();
        feed.stops = CsvTable {
            headers: vec![
                "stop_id".into(),
                "location_type".into(),
                "parent_station".into(),
            ],
            rows: vec![
                Stop {
                    stop_id: feed.pool.intern("ST1"),
                    location_type: Some(LocationType::Station),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("E1"),
                    location_type: Some(LocationType::EntranceOrExit),
                    parent_station: Some(feed.pool.intern("ST1")),
                    ..Default::default()
                },
                Stop {
                    stop_id: feed.pool.intern("P1"),
                    location_type: Some(LocationType::StopOrPlatform),
                    parent_station: Some(feed.pool.intern("ST1")),
                    ..Default::default()
                },
            ],
            row_numbers: vec![2, 3, 4],
        }
        .into();
        // Bidirectional pathway between E1 and P1
        feed.pathways = Some(CsvTable {
            headers: vec![
                "pathway_id".into(),
                "from_stop_id".into(),
                "to_stop_id".into(),
                "is_bidirectional".into(),
            ],
            rows: vec![Pathway {
                pathway_id: feed.pool.intern("PW1"),
                from_stop_id: feed.pool.intern("E1"),
                to_stop_id: feed.pool.intern("P1"),
                is_bidirectional: Bidirectional::Bidirectional,
                ..Default::default()
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        PathwayReachableLocationValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    #[test]
    fn a_repeated_stop_id_is_reported_with_its_last_row() {
        let mut feed = GtfsFeed::default();
        let station = Some(LocationType::Station);
        let rows = [("ST1", station), ("P1", None), ("P1", None), ("P2", None)];
        let rows = rows.map(|(id, location_type)| Stop {
            stop_id: feed.pool.intern(id),
            location_type,
            parent_station: Some(feed.pool.intern("ST1")),
            ..Default::default()
        });
        feed.stops = CsvTable {
            rows: rows.to_vec(),
            ..Default::default()
        }
        .into();
        feed.pathways = Some(CsvTable {
            rows: vec![Pathway {
                from_stop_id: feed.pool.intern("P1"),
                to_stop_id: feed.pool.intern("P2"),
                ..Default::default()
            }],
            ..Default::default()
        });

        let mut notices = NoticeContainer::new();
        PathwayReachableLocationValidator.validate(&feed, &mut notices);

        let rows: Vec<_> = notices
            .iter()
            .map(|notice| notice.context["csvRowNumber"].as_u64().unwrap())
            .collect();
        assert_eq!(rows, [4, 4, 5]);
    }
}

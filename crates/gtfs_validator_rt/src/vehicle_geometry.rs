use std::collections::{BTreeMap, HashMap};

use gtfs_guru_core::{
    feed::{SHAPES_FILE, STOPS_FILE},
    rules::{shape_to_stop_matching::nearest_point_on_segment, spherical_distance_meters},
    GtfsFeed, NoticeGeometry, NoticeGeometryPoint,
};
use gtfs_guru_model::{DirectionId, Route, RouteType, Shape, StringId, Trip};
use gtfs_guru_report::RealtimeDetourSummary;

use crate::proto::{
    alert::Effect, Alert, EntitySelector, FeedMessage, TranslatedString, TripDescriptor,
    VehiclePosition,
};
use crate::rules::{Checks, Location, Rule, MAX_POSIX_SECONDS};
use crate::RtFeed;

const COVERAGE_BUFFER_METERS: f64 = 1609.344;
const TRIP_BUFFER_METERS: f64 = 200.0;
type Point = (f64, f64);

pub(crate) struct VehicleGeometry<'a> {
    feed: &'a GtfsFeed,
    shapes: HashMap<StringId, Vec<&'a Shape>>,
    coverage: Option<CoverageBounds>,
    detours: Vec<Detour<'a>>,
}

struct Detour<'a> {
    id: &'a str,
    alert: &'a Alert,
    position_count: usize,
}

impl<'a> VehicleGeometry<'a> {
    pub(crate) fn new(
        feed: &'a GtfsFeed,
        rt: &'a RtFeed,
        companion_alerts: Option<&'a FeedMessage>,
    ) -> Self {
        let mut shapes = HashMap::<_, Vec<_>>::new();
        let shape_rows = feed
            .shapes
            .as_ref()
            .filter(|_| !feed.table_has_errors(SHAPES_FILE))
            .map_or(&[][..], |table| &table.rows);
        for shape in shape_rows {
            shapes.entry(shape.shape_id).or_default().push(shape);
        }
        for points in shapes.values_mut() {
            points.sort_by_key(|point| point.shape_pt_sequence);
        }
        let coverage =
            CoverageBounds::new(shape_rows.iter().filter_map(shape_point)).or_else(|| {
                if feed.table_has_errors(STOPS_FILE) {
                    return None;
                }
                CoverageBounds::new(
                    feed.stops
                        .rows
                        .iter()
                        .filter_map(|stop| valid_point(stop.stop_lat?, stop.stop_lon?)),
                )
            });
        let detours = std::iter::once(&rt.message)
            .chain(companion_alerts.or(rt.service_alerts.as_ref()))
            .flat_map(|message| &message.entity)
            .filter(|entity| !entity.is_deleted.unwrap_or(false))
            .filter_map(|entity| {
                let alert = entity.alert.as_ref()?;
                (alert.effect() == Effect::Detour).then_some(Detour {
                    id: &entity.id,
                    alert,
                    position_count: 0,
                })
            })
            .collect();
        Self {
            feed,
            shapes,
            coverage,
            detours,
        }
    }

    pub(crate) fn check_position(
        &mut self,
        vehicle: &VehiclePosition,
        trip: Option<&Trip>,
        route: Option<&Route>,
        location: Location<'_>,
        checks: &mut Checks<'_>,
    ) {
        let Some(position) = vehicle.position.as_ref().and_then(|position| {
            valid_point(f64::from(position.latitude), f64::from(position.longitude))
        }) else {
            return;
        };
        if let Some(bounds) = &self.coverage {
            let distance = bounds.distance(position);
            if distance > COVERAGE_BUFFER_METERS {
                let mut notice = checks
                    .notice(Rule::OutsideCoverage, "vehicle.position", location)
                    .with_geometry(NoticeGeometry::PointAndBounds {
                        point: geometry_point(position),
                        south_west: NoticeGeometryPoint::new(bounds.south, bounds.west),
                        north_east: NoticeGeometryPoint::new(
                            bounds.north,
                            bounds.west + bounds.width,
                        ),
                    });
                notice.insert_context_field("distanceMeters", distance);
                notice.insert_context_field("limitMeters", COVERAGE_BUFFER_METERS);
                checks.notices.push(notice);
                return;
            }
        }

        let Some(trip) = trip else { return };
        let Some(shape_id) = trip.shape_id else {
            return;
        };
        let Some(points) = self.shapes.get(&shape_id) else {
            return;
        };
        let Some((line, nearest, distance)) = points
            .split(|row| shape_point(row).is_none())
            .flat_map(|line| {
                line.windows(2).filter_map(move |pair| {
                    let (nearest, distance) = nearest_point_on_segment(
                        position,
                        shape_point(pair[0])?,
                        shape_point(pair[1])?,
                    );
                    Some((line, nearest, distance))
                })
            })
            .min_by(|left, right| left.2.total_cmp(&right.2))
        else {
            return;
        };
        if distance <= TRIP_BUFFER_METERS {
            return;
        }
        if !self.detours.is_empty() {
            if let Some(index) =
                self.matching_detour(vehicle, trip, route, location.stop, checks.rt)
            {
                // Attribute each position to one alert, even when detours overlap.
                self.detours[index].position_count += 1;
                return;
            }
        }
        let mut notice = checks
            .notice(Rule::OffTripShape, "vehicle.position", location)
            .with_geometry(NoticeGeometry::PointAndLine {
                point: geometry_point(position),
                line: line
                    .iter()
                    .filter_map(|row| shape_point(row))
                    .map(geometry_point)
                    .collect(),
                nearest_point: Some(geometry_point(nearest)),
            });
        notice.insert_context_field("shapeId", self.feed.pool.resolve(shape_id));
        notice.insert_context_field("distanceMeters", distance);
        notice.insert_context_field("limitMeters", TRIP_BUFFER_METERS);
        checks.notices.push(notice);
    }

    pub(crate) fn into_detour_summaries(self) -> Vec<RealtimeDetourSummary> {
        let mut by_id = BTreeMap::new();
        for detour in self
            .detours
            .into_iter()
            .filter(|detour| detour.position_count > 0)
        {
            let summary = by_id
                .entry(detour.id)
                .or_insert_with(|| RealtimeDetourSummary {
                    alert_id: detour.id.to_owned(),
                    position_count: 0,
                    title: first_translation(detour.alert.header_text.as_ref()).map(str::to_owned),
                    url: first_translation(detour.alert.url.as_ref()).map(str::to_owned),
                });
            summary.position_count += detour.position_count;
        }
        by_id.into_values().collect()
    }

    fn matching_detour(
        &self,
        vehicle: &VehiclePosition,
        trip: &Trip,
        route: Option<&Route>,
        stop_id: Option<&str>,
        rt: &RtFeed,
    ) -> Option<usize> {
        let descriptor = vehicle.trip.as_ref()?;
        let valid_timestamp = |timestamp: &u64| (1..=MAX_POSIX_SECONDS).contains(timestamp);
        let at = vehicle
            .timestamp
            .filter(valid_timestamp)
            .or_else(|| rt.message.header.timestamp.filter(valid_timestamp))
            .unwrap_or_else(|| rt.fetched_at.timestamp().max(0) as u64);
        let agency = route.and_then(|route| route.agency_id).or_else(|| {
            let [agency] = self.feed.agency.rows.as_slice() else {
                return None;
            };
            agency.agency_id
        });
        let direction = match trip.direction_id {
            Some(DirectionId::Direction0) => Some(0),
            Some(DirectionId::Direction1) => Some(1),
            _ => descriptor.direction_id,
        };
        let target = DetourTarget {
            trip: descriptor,
            route_id: self.feed.pool.resolve(trip.route_id),
            route_type: route
                .map(|route| route.route_type)
                .filter(|kind| *kind != RouteType::Unknown),
            agency_id: agency.map(|id| self.feed.pool.resolve(id)),
            direction,
            stop_id,
        };
        self.detours.iter().position(|detour| {
            let alert = detour.alert;
            let periods = if alert.impact_period.is_empty() {
                &alert.active_period
            } else {
                &alert.impact_period
            };
            (periods.is_empty()
                || periods.iter().any(|period| {
                    period
                        .start
                        .is_none_or(|start| start <= at && start <= MAX_POSIX_SECONDS)
                        && period
                            .end
                            .is_none_or(|end| at < end && end <= MAX_POSIX_SECONDS)
                }))
                && alert
                    .informed_entity
                    .iter()
                    .any(|selector| target.matches(selector))
        })
    }
}

struct DetourTarget<'a> {
    trip: &'a TripDescriptor,
    route_id: String,
    route_type: Option<RouteType>,
    agency_id: Option<String>,
    direction: Option<u32>,
    stop_id: Option<&'a str>,
}

impl DetourTarget<'_> {
    fn matches(&self, selector: &EntitySelector) -> bool {
        let trip = selector.trip.as_ref();
        let has_trip_or_route = selector
            .route_id
            .as_deref()
            .is_some_and(|id| !id.is_empty())
            || trip.is_some_and(|trip| {
                [&trip.trip_id, &trip.route_id]
                    .into_iter()
                    .any(|id| id.as_ref().is_some_and(|id| !id.is_empty()))
            });
        has_trip_or_route
            && agrees(selector.route_id.as_deref(), Some(self.route_id.as_str()))
            && agrees(selector.agency_id.as_deref(), self.agency_id.as_deref())
            && agrees(
                selector.route_type.map(RouteType::from_i32),
                self.route_type,
            )
            && agrees(selector.direction_id, self.direction)
            && agrees(selector.stop_id.as_deref(), self.stop_id)
            && trip.is_none_or(|trip| {
                agrees(trip.trip_id.as_deref(), self.trip.trip_id.as_deref())
                    && agrees(trip.route_id.as_deref(), Some(self.route_id.as_str()))
                    && agrees(trip.direction_id, self.direction)
                    && agrees(trip.start_date.as_deref(), self.trip.start_date.as_deref())
                    && agrees(trip.start_time.as_deref(), self.trip.start_time.as_deref())
                    && agrees(
                        trip.schedule_relationship,
                        Some(self.trip.schedule_relationship() as i32),
                    )
            })
    }
}

fn agrees<T: PartialEq>(constraint: Option<T>, value: Option<T>) -> bool {
    constraint.is_none() || constraint == value
}

fn shape_point(row: &Shape) -> Option<Point> {
    valid_point(row.shape_pt_lat, row.shape_pt_lon)
}

fn geometry_point((lat, lon): Point) -> NoticeGeometryPoint {
    NoticeGeometryPoint::new(lat, lon)
}

fn first_translation(text: Option<&TranslatedString>) -> Option<&str> {
    text?.translation.iter().find_map(|translation| {
        let text = translation.text.trim();
        (!text.is_empty()).then_some(text)
    })
}

fn valid_point(lat: f64, lon: f64) -> Option<Point> {
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((lat, lon))
}

struct CoverageBounds {
    south: f64,
    north: f64,
    west: f64,
    width: f64,
}

impl CoverageBounds {
    fn new(points: impl Iterator<Item = Point>) -> Option<Self> {
        let (mut south, mut north) = (90.0_f64, -90.0_f64);
        let mut longitudes = Vec::new();
        for (lat, lon) in points {
            south = south.min(lat);
            north = north.max(lat);
            longitudes.push(lon);
        }
        longitudes.sort_unstable_by(f64::total_cmp);
        let first = *longitudes.first()?;
        let last = *longitudes.last()?;
        // The complement of the largest gap is the tight longitude interval,
        // including feeds that cross the antimeridian.
        let (mut west, mut gap) = (first, 360.0 - (last - first));
        if last - first > 180.0 {
            for pair in longitudes.windows(2) {
                let width = pair[1] - pair[0];
                if width > gap {
                    (west, gap) = (pair[1], width);
                }
            }
        }
        Some(Self {
            south,
            north,
            west,
            width: 360.0 - gap,
        })
    }

    fn distance(&self, (lat, lon): Point) -> f64 {
        let offset = (lon - self.west).rem_euclid(360.0);
        if offset <= self.width {
            return spherical_distance_meters(lat, lon, lat.clamp(self.south, self.north), lon);
        }
        let east_gap = offset - self.width;
        let west_gap = 360.0 - offset;
        let edge_lon = if east_gap < west_gap {
            self.west + self.width
        } else {
            self.west
        };
        // Find the closest latitude on the nearer meridian, also checking its
        // endpoints when the projection falls on the opposite hemisphere.
        let angle = lat.to_radians();
        let gap = east_gap.min(west_gap).to_radians();
        let projected_lat = angle.sin().atan2(angle.cos() * gap.cos()).to_degrees();
        [
            self.south,
            projected_lat.clamp(self.south, self.north),
            self.north,
        ]
        .into_iter()
        .map(|edge_lat| spherical_distance_meters(lat, lon, edge_lat, edge_lon))
        .fold(f64::INFINITY, f64::min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_wraps_at_the_antimeridian_and_uses_meters_at_high_latitude() {
        let bounds = CoverageBounds::new([(80.0, 179.0), (80.1, -179.0)].into_iter()).unwrap();
        assert_eq!(bounds.distance((80.05, 180.0)), 0.0);
        assert!(bounds.distance((80.05, 0.0)) > 1_000_000.0);
        assert!(bounds.distance((80.05, -178.95)) < COVERAGE_BUFFER_METERS);
        assert!(bounds.distance((80.05, -178.9)) > COVERAGE_BUFFER_METERS);
    }
}

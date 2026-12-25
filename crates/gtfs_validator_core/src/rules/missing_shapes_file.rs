use crate::feed::SHAPES_FILE;
use crate::{GtfsFeed, NoticeContainer, Validator};
use gtfs_guru_model::StopTime;

/// `shapes.txt` is recommended unless the feed only describes demand-responsive
/// service (canonical `MissingShapesFileValidator`, v9.0).
///
/// The notice fires when `shapes.txt` is absent or has no records and the feed
/// has neither zone-based DRT (a stop time with `location_id` and no
/// `stop_id`) nor fixed-stops DRT (`location_groups.txt` has records and a
/// stop time has `location_group_id` and no `stop_id`).
#[derive(Debug, Default)]
pub struct MissingShapesFileValidator;

impl Validator for MissingShapesFileValidator {
    fn name(&self) -> &'static str {
        "missing_shapes_file"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        // The canonical validator takes the whole feed as a dependency, so it
        // is skipped when any table failed to parse.
        if !feed.parsed_successfully() {
            return;
        }
        let missing_shapes = feed
            .shapes
            .as_ref()
            .map(|shapes| shapes.is_empty())
            .unwrap_or(true);
        if !missing_shapes {
            return;
        }
        let has_location_groups = feed
            .location_groups
            .as_ref()
            .is_some_and(|groups| !groups.rows.is_empty());
        let is_drt = |stop_time: &StopTime| {
            stop_time.stop_id.0 == 0
                && (stop_time.location_id.is_some()
                    || has_location_groups && stop_time.location_group_id.is_some())
        };
        // Rows without a trip_id do not count, so ask the patterns of trips.
        let patterns = feed.stop_times.patterns();
        let has_drt = patterns.map(|trip| trip.rows.iter().any(is_drt));
        let mut trips = patterns.trips().iter();
        if trips.any(|trip| has_drt[trip.pattern as usize]) {
            return;
        }
        notices.push_missing_recommended_file(SHAPES_FILE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape_lines::Shapes;
    use crate::CsvTable;
    use gtfs_guru_model::{LocationGroup, Shape, StringId};

    fn codes(feed: &GtfsFeed) -> Vec<String> {
        let mut notices = NoticeContainer::new();
        MissingShapesFileValidator.validate(feed, &mut notices);
        notices.iter().map(|n| n.code.clone()).collect()
    }

    fn stop_time(feed: &mut GtfsFeed, stop: Option<&str>, location: Option<&str>) -> StopTime {
        StopTime {
            trip_id: feed.pool.intern("t1"),
            stop_id: stop.map(|s| feed.pool.intern(s)).unwrap_or_default(),
            location_id: location.map(|l| feed.pool.intern(l)),
            ..Default::default()
        }
    }

    fn set_stop_time(feed: &mut GtfsFeed, stop_time: StopTime) {
        feed.stop_times = CsvTable {
            rows: vec![stop_time],
            ..Default::default()
        }
        .into();
    }

    #[test]
    fn reports_missing_shapes_for_fixed_route_feed() {
        let mut feed = GtfsFeed::default();
        let st = stop_time(&mut feed, Some("s1"), None);
        set_stop_time(&mut feed, st);
        assert_eq!(codes(&feed), vec!["missing_recommended_file"]);
    }

    #[test]
    fn reports_empty_shapes_file() {
        let mut feed = GtfsFeed::default();
        feed.shapes = Some(Shapes::default());
        assert_eq!(codes(&feed), vec!["missing_recommended_file"]);
    }

    #[test]
    fn accepts_present_shapes() {
        let feed = GtfsFeed {
            shapes: Some(Shapes::from(CsvTable {
                headers: vec!["shape_id".into()],
                rows: vec![Shape::default()],
                row_numbers: vec![2],
            })),
            ..Default::default()
        };
        assert!(codes(&feed).is_empty());
    }

    #[test]
    fn exempts_zone_based_drt() {
        let mut feed = GtfsFeed::default();
        let mut st = stop_time(&mut feed, None, Some("zone"));
        set_stop_time(&mut feed, st.clone());
        assert!(codes(&feed).is_empty());

        st.trip_id = StringId(0);
        set_stop_time(&mut feed, st);
        assert_eq!(codes(&feed), vec!["missing_recommended_file"]);
    }

    #[test]
    fn exempts_fixed_stops_drt_only_with_location_groups() {
        let mut feed = GtfsFeed::default();
        let group = feed.pool.intern("g1");
        let mut st = stop_time(&mut feed, None, None);
        st.location_group_id = Some(group);
        set_stop_time(&mut feed, st);
        assert_eq!(codes(&feed), vec!["missing_recommended_file"]);

        feed.location_groups = Some(CsvTable {
            headers: vec!["location_group_id".into()],
            rows: vec![LocationGroup::default()],
            row_numbers: vec![2],
        });
        assert!(codes(&feed).is_empty());
    }
}

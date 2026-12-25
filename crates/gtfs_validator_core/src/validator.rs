#[cfg(feature = "parallel")]
use rayon::prelude::*;
use std::panic::{catch_unwind, AssertUnwindSafe};
use web_time::Instant;

use crate::progress::ProgressHandler;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice};

pub trait Validator: Send + Sync {
    fn name(&self) -> &'static str;
    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer);
}

#[derive(Default)]
pub struct ValidatorRunner {
    validators: Vec<Box<dyn Validator>>,
}

impl ValidatorRunner {
    pub fn new() -> Self {
        Self {
            validators: Vec::new(),
        }
    }

    pub fn register<V>(&mut self, validator: V)
    where
        V: Validator + 'static,
    {
        self.validators.push(Box::new(validator));
    }

    pub fn run(&self, feed: &GtfsFeed) -> NoticeContainer {
        let mut notices = NoticeContainer::new();
        self.run_with(feed, &mut notices);
        notices
    }

    pub fn run_with(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        self.run_with_progress(feed, notices, None)
    }

    /// Run all validators and collect detailed timing information
    pub fn run_with_timing(
        &self,
        feed: &GtfsFeed,
        notices: &mut NoticeContainer,
        timing: &crate::timing::TimingCollector,
    ) {
        self.run_with_progress_and_timing(feed, notices, None, Some(timing))
    }

    pub fn run_with_progress(
        &self,
        feed: &GtfsFeed,
        notices: &mut NoticeContainer,
        progress: Option<&dyn ProgressHandler>,
    ) {
        self.run_with_progress_and_timing(feed, notices, progress, None);
    }

    /// Run validators with optional progress tracking and timing collection
    pub fn run_with_progress_and_timing(
        &self,
        feed: &GtfsFeed,
        notices: &mut NoticeContainer,
        progress: Option<&dyn ProgressHandler>,
        timing: Option<&crate::timing::TimingCollector>,
    ) {
        // Capture thread-local context before execution
        let ctx = crate::ValidationContextState::capture();

        if let Some(p) = progress {
            p.set_total_validators(self.validators.len());
        }

        #[cfg(feature = "parallel")]
        let (new_notices, incomplete) = self.run_parallel(feed, &ctx, progress, timing);

        #[cfg(not(feature = "parallel"))]
        let (new_notices, incomplete) = self.run_sequential(feed, &ctx, progress, timing);

        notices.merge(new_notices);
        if let Some(incomplete) = incomplete {
            notices.push(cancelled_notice(
                self.validators[incomplete.first].name(),
                incomplete.count,
                self.validators.len(),
            ));
        }
    }

    #[cfg(feature = "parallel")]
    fn run_parallel(
        &self,
        feed: &GtfsFeed,
        ctx: &crate::ValidationContextState,
        progress: Option<&dyn ProgressHandler>,
        timing: Option<&crate::timing::TimingCollector>,
    ) -> (NoticeContainer, Option<Incomplete>) {
        let notice_limit = ctx.notice_group_limit;
        self.validators
            .par_iter()
            .enumerate()
            .map(|(index, validator)| {
                // Propagate thread-local context to worker thread
                let _guards = ctx.apply();
                self.run_tracked(index, validator.as_ref(), feed, progress, timing)
            })
            .reduce(
                // rayon may call the identity on worker threads where the
                // thread-local limit isn't set, so pass it explicitly.
                || (NoticeContainer::with_group_limit(notice_limit), None),
                |(mut a, a_incomplete), (b, b_incomplete)| {
                    a.merge(b);
                    (a, Incomplete::combine(a_incomplete, b_incomplete))
                },
            )
    }

    #[cfg(not(feature = "parallel"))]
    fn run_sequential(
        &self,
        feed: &GtfsFeed,
        ctx: &crate::ValidationContextState,
        progress: Option<&dyn ProgressHandler>,
        timing: Option<&crate::timing::TimingCollector>,
    ) -> (NoticeContainer, Option<Incomplete>) {
        // Set context once for sequential execution
        let _guards = ctx.apply();

        self.validators
            .iter()
            .enumerate()
            .map(|(index, validator)| {
                self.run_tracked(index, validator.as_ref(), feed, progress, timing)
            })
            .fold(
                (
                    NoticeContainer::with_group_limit(ctx.notice_group_limit),
                    None,
                ),
                |(mut a, a_incomplete), (b, b_incomplete)| {
                    a.merge(b);
                    (a, Incomplete::combine(a_incomplete, b_incomplete))
                },
            )
    }

    /// Runs one validator with progress and timing bookkeeping. A validator is
    /// skipped once the run is cancelled, and counted as incomplete if the run
    /// was cancelled by the time it returned (it may have stopped early).
    fn run_tracked(
        &self,
        index: usize,
        validator: &dyn Validator,
        feed: &GtfsFeed,
        progress: Option<&dyn ProgressHandler>,
        timing: Option<&crate::timing::TimingCollector>,
    ) -> (NoticeContainer, Option<Incomplete>) {
        if let Some(p) = progress {
            p.on_start_validation(validator.name());
        }

        let res = if crate::is_cancelled() {
            NoticeContainer::new()
        } else {
            // `web_time::Instant` is backed by `performance.now()` on wasm32,
            // so this path keeps real timings in the browser under `parallel`.
            let start = Instant::now();
            let res = self.run_single_validator(validator, feed);
            if let Some(t) = timing {
                t.record(
                    validator.name(),
                    start.elapsed(),
                    crate::timing::TimingCategory::Validation,
                );
            }
            res
        };

        if let Some(p) = progress {
            p.on_finish_validation(validator.name());
            p.increment_validator_progress();
        }

        let incomplete = crate::is_cancelled().then_some(Incomplete {
            first: index,
            count: 1,
        });
        (res, incomplete)
    }

    fn run_single_validator(&self, validator: &dyn Validator, feed: &GtfsFeed) -> NoticeContainer {
        let mut local_notices = NoticeContainer::new();
        let start = Instant::now();

        // Set resolver hook for StringId serialization
        let pool = feed.pool.clone();
        gtfs_guru_model::set_thread_local_resolver(move |id| pool.resolve(id));

        let result = catch_unwind(AssertUnwindSafe(|| {
            validator.validate(feed, &mut local_notices)
        }));

        // Clear hooks after validation
        gtfs_guru_model::clear_thread_local_hooks();

        let elapsed = start.elapsed();

        if elapsed.as_millis() > 500
            && crate::performance_logs_enabled()
            && std::env::var_os("GTFS_PERF_DEBUG").is_some()
        {
            eprintln!("[PERF] Validator {} took: {:?}", validator.name(), elapsed);
        }

        if let Err(panic) = result {
            local_notices.push(runtime_exception_in_validator_error_notice(
                validator.name(),
                "panic",
                panic_payload_message(&*panic),
            ));
        }
        local_notices
    }

    pub fn len(&self) -> usize {
        self.validators.len()
    }

    pub fn is_empty(&self) -> bool {
        self.validators.is_empty()
    }
}

/// Canonical system error for a validator that could not finish: a panic, or
/// a rule that stopped at a resource bound (`exception` names which).
pub(crate) fn runtime_exception_in_validator_error_notice(
    validator: &str,
    exception: &str,
    message: String,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "runtime_exception_in_validator_error",
        NoticeSeverity::Error,
        "runtime exception while validating gtfs",
    );
    notice.insert_context_field("exception", exception);
    notice.insert_context_field("message", message);
    notice.insert_context_field("validator", validator);
    notice.field_order = vec!["exception".into(), "message".into(), "validator".into()];
    notice
}

/// Validators a cancelled run did not finish: the first in registration order
/// (so the report names the same one however rayon scheduled them) and how many.
#[derive(Clone, Copy, Debug)]
struct Incomplete {
    first: usize,
    count: usize,
}

impl Incomplete {
    fn combine(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        match (a, b) {
            (Some(a), Some(b)) => Some(Self {
                first: a.first.min(b.first),
                count: a.count + b.count,
            }),
            (a, b) => a.or(b),
        }
    }
}

/// The one system error a cancelled run reports, in place of the notices the
/// unfinished validators would have produced. The notices of validators that
/// did finish stay in the container.
pub(crate) fn cancelled_notice(
    validator: &str,
    incomplete: usize,
    total: usize,
) -> ValidationNotice {
    runtime_exception_in_validator_error_notice(
        validator,
        "cancelled",
        format!(
            "validation was cancelled before it finished: {incomplete} of {total} validators \
             did not complete, so the report is incomplete"
        ),
    )
}

#[allow(dead_code)]
fn thread_execution_error_notice(message: &str) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "thread_execution_error",
        NoticeSeverity::Error,
        "thread execution error",
    );
    notice.insert_context_field("exception", "thread_execution_error");
    notice.insert_context_field("message", message);
    notice.field_order = vec!["exception".into(), "message".into()];
    notice
}

fn panic_payload_message(panic: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = panic.downcast_ref::<&str>() {
        message.to_string()
    } else if let Some(message) = panic.downcast_ref::<String>() {
        message.clone()
    } else {
        "panic".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NoticeSeverity, ValidationNotice};

    struct TestValidator;

    impl Validator for TestValidator {
        fn name(&self) -> &'static str {
            "test_validator"
        }

        fn validate(&self, _feed: &GtfsFeed, notices: &mut NoticeContainer) {
            notices.push(ValidationNotice::new(
                "TEST_NOTICE",
                NoticeSeverity::Info,
                "validator ran",
            ));
        }
    }

    #[test]
    fn runs_registered_validators() {
        let mut runner = ValidatorRunner::new();
        runner.register(TestValidator);

        let feed = dummy_feed();
        let notices = runner.run(&feed);

        assert_eq!(notices.len(), 1);
        assert_eq!(notices.iter().next().unwrap().code, "TEST_NOTICE");
    }

    /// Stands in for a validator stuck in a long loop: it only returns once
    /// the run is cancelled (or after a generous safety limit).
    struct SpinUntilCancelled;

    impl Validator for SpinUntilCancelled {
        fn name(&self) -> &'static str {
            "spin_until_cancelled"
        }

        fn validate(&self, _feed: &GtfsFeed, _notices: &mut NoticeContainer) {
            let start = std::time::Instant::now();
            while !crate::is_cancelled() && start.elapsed() < std::time::Duration::from_secs(60) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }

    fn cancelled_notices(notices: &NoticeContainer) -> Vec<&ValidationNotice> {
        notices
            .iter()
            .filter(|n| n.code == "runtime_exception_in_validator_error")
            .collect()
    }

    #[test]
    fn cancelled_run_returns_promptly_and_reports_once() {
        let mut runner = ValidatorRunner::new();
        runner.register(SpinUntilCancelled);
        runner.register(TestValidator);
        runner.register(SpinUntilCancelled);

        let token = crate::CancellationToken::new();
        let _guard = crate::set_cancellation_token(Some(token.clone()));
        let canceller = {
            let token = token.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                token.cancel();
            })
        };

        let start = std::time::Instant::now();
        let notices = runner.run(&dummy_feed());
        let elapsed = start.elapsed();
        canceller.join().unwrap();

        assert!(elapsed < std::time::Duration::from_secs(10), "{elapsed:?}");
        let cancelled = cancelled_notices(&notices);
        assert_eq!(cancelled.len(), 1);
        let notice = cancelled[0];
        assert_eq!(notice.context["exception"], "cancelled");
        // Named after the first unfinished validator in registration order,
        // however the validators were scheduled.
        assert_eq!(notice.context["validator"], "spin_until_cancelled");
    }

    #[test]
    fn pre_cancelled_run_skips_every_validator() {
        let mut runner = ValidatorRunner::new();
        runner.register(TestValidator);
        runner.register(TestValidator);

        let token = crate::CancellationToken::new();
        token.cancel();
        let _guard = crate::set_cancellation_token(Some(token));
        let notices = runner.run(&dummy_feed());

        assert!(notices.iter().all(|n| n.code != "TEST_NOTICE"));
        let cancelled = cancelled_notices(&notices);
        assert_eq!(cancelled.len(), 1);
        assert_eq!(cancelled[0].context["validator"], "test_validator");
        assert!(cancelled[0].context["message"]
            .as_str()
            .unwrap()
            .contains("2 of 2 validators"));
    }

    #[test]
    fn token_that_never_fires_changes_nothing() {
        let mut runner = ValidatorRunner::new();
        runner.register(TestValidator);

        let without = runner.run(&dummy_feed());
        let _guard = crate::set_cancellation_token(Some(crate::CancellationToken::new()));
        let with = runner.run(&dummy_feed());

        let codes = |n: &NoticeContainer| n.iter().map(|n| n.code.clone()).collect::<Vec<_>>();
        assert_eq!(codes(&without), codes(&with));
        assert_eq!(codes(&with), vec!["TEST_NOTICE".to_string()]);
    }

    /// Something for every rule that reads stop_times.txt.
    const FEED: &[(&str, &str)] = &[
        (
            "agency.txt",
            "agency_id,agency_name,agency_url,agency_timezone,agency_lang\n\
             A,Agency,https://example.com,UTC,en\n",
        ),
        (
            "stops.txt",
            "stop_id,stop_name,stop_lat,stop_lon,location_type,parent_station,zone_id\n\
             S1,First,50.0,10.0,0,,\n\
             S2,Second,50.1,10.1,0,,Z\n\
             S3,Third,50.2,10.2,0,P,\n\
             P,Station,50.2,10.2,1,,\n",
        ),
        (
            "routes.txt",
            "route_id,agency_id,route_short_name,route_type,continuous_pickup,continuous_drop_off\n\
             R,A,1,3,0,1\n",
        ),
        (
            "trips.txt",
            "route_id,service_id,trip_id,trip_headsign,block_id,shape_id,bikes_allowed\n\
             R,W,T1,Second,B,L,1\n\
             R,W,T2,Third,B,,1\n",
        ),
        (
            "stop_times.txt",
            "trip_id,arrival_time,departure_time,stop_id,location_group_id,location_id,stop_sequence,\
             stop_headsign,pickup_type,drop_off_type,pickup_booking_rule_id,drop_off_booking_rule_id,\
             continuous_pickup,continuous_drop_off,shape_dist_traveled,timepoint,\
             start_pickup_drop_off_window,end_pickup_drop_off_window\n\
             T1,08:00:00,08:00:00,S1,,,1,X,0,0,,,1,1,0,1,,\n\
             T1,08:10:00,08:10:00,S2,,,2,X,0,0,,,1,1,1.5,1,,\n\
             T1,08:20:00,08:20:00,S3,,,3,X,0,0,,,1,1,3,1,,\n\
             T2,,,,G,,1,,2,2,K,K,1,1,,,09:00:00,10:00:00\n\
             T2,,,,,Q,2,,2,2,K,K,1,1,,,09:30:00,11:00:00\n",
        ),
        (
            "calendar.txt",
            "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date\n\
             W,1,1,1,1,1,1,1,20260101,20261231\n",
        ),
        (
            "shapes.txt",
            "shape_id,shape_pt_lat,shape_pt_lon,shape_pt_sequence,shape_dist_traveled\n\
             L,50.0,10.0,1,0\n\
             L,50.1,10.1,2,1.5\n\
             L,50.2,10.2,3,3\n",
        ),
        (
            "frequencies.txt",
            "trip_id,start_time,end_time,headway_secs\nT1,08:00:00,10:00:00,600\n",
        ),
        (
            "transfers.txt",
            "from_stop_id,to_stop_id,transfer_type,from_trip_id,to_trip_id\nS3,S1,4,T1,T2\n",
        ),
        (
            "translations.txt",
            "table_name,field_name,language,translation,record_id,record_sub_id,field_value\n\
             stop_times,stop_headsign,de,Y,T1,1,\n\
             shapes,shape_id,de,Y,L,1,\n\
             shapes,shape_id,fr,Y,,,L\n",
        ),
        (
            "booking_rules.txt",
            "booking_rule_id,booking_type,prior_notice_duration_min\nK,1,30\n",
        ),
        (
            "location_groups.txt",
            "location_group_id,location_group_name\nG,Group\n",
        ),
        (
            "location_group_stops.txt",
            "location_group_id,stop_id\nG,S1\n",
        ),
        (
            "locations.geojson",
            r#"{"type": "FeatureCollection", "features": [{"id": "Q", "type": "Feature",
                "properties": {}, "geometry": {"type": "Polygon",
                "coordinates": [[[10.0, 50.0], [10.1, 50.0], [10.1, 50.1], [10.0, 50.0]]]}}]}"#,
        ),
        (
            "fare_attributes.txt",
            "fare_id,price,currency_type,payment_method,transfers\nF,1,EUR,0,0\n",
        ),
        ("fare_rules.txt", "fare_id,route_id,origin_id\nF,R,Z\n"),
    ];

    /// Rules that still go over the rows of the written out table.
    const WRITING_OUT: &[&str] = &[
        "block_trips_with_overlapping_stop_times",
        "continuous_pickup_drop_off",
        "duplicate_trip",
        "duplicate_trips",
        "location_id_foreign_key",
        "overlapping_pickup_drop_off_zone",
        "pickup_booking_rule_id",
        "pickup_drop_off_window",
        "referential_integrity",
        "required_fields_non_empty",
        "required_tables_not_empty",
        "shape_to_stop_matching",
        "stop_headsign_format",
        "stop_time_arrival_departure_time",
        "stop_time_increasing_distance",
        "stop_time_travel_speed",
        "stop_times_geography_id_presence",
        "stop_times_record",
        "stop_times_shape_dist_traveled_presence",
        "stop_zone_id",
        "timepoint_time",
        "too_many_consecutive_stop_times_with_same_time",
        "transfers_in_seat_transfer_type",
        "transfers_trip_reference",
        "translation_field_and_reference",
        "trip_headsign_matches_intermediate_stop",
        "trip_shape_id_conditional",
        "trip_usability",
        "trip_usage",
        "trip_with_shape_dist_traveled_but_no_shape_distances",
        "unsorted_stop_times",
    ];

    /// Loads [`FEED`] from a directory of the test with this name.
    fn load_feed(test: &str) -> GtfsFeed {
        let dir = std::env::temp_dir().join(format!("gtfs_guru_{test}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in FEED {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let feed = GtfsFeed::from_input(&crate::GtfsInput::from_path(&dir).unwrap()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        feed
    }

    /// The rows of stop_times.txt take many times the memory of its patterns.
    #[test]
    fn no_rule_writes_out_stop_times() {
        let feed = load_feed("stop_times");
        assert!(feed.parsed_successfully(), "{:?}", feed.table_statuses);
        assert_eq!(feed.stop_times.len(), 5);

        let mut writing = std::collections::BTreeSet::new();
        for (google, thorough) in [(false, false), (false, true), (true, false)] {
            let _google = crate::set_google_rules_enabled(google);
            let _thorough = crate::set_thorough_mode_enabled(thorough);
            for validator in &crate::default_runner().validators {
                let feed = feed.clone();
                assert!(!feed.stop_times.is_written_out());
                validator.validate(&feed, &mut NoticeContainer::new());
                if feed.stop_times.is_written_out() {
                    writing.insert(validator.name());
                }
            }
        }
        assert_eq!(writing, WRITING_OUT.iter().copied().collect());
    }

    /// The rows of shapes.txt take several times the memory of its lines.
    #[test]
    fn only_shape_matching_writes_out_shapes() {
        let feed = load_feed("shapes");
        assert!(feed.parsed_successfully(), "{:?}", feed.table_statuses);

        let mut writing = std::collections::BTreeSet::new();
        for (google, thorough) in [(false, false), (false, true), (true, false)] {
            let _google = crate::set_google_rules_enabled(google);
            let _thorough = crate::set_thorough_mode_enabled(thorough);
            for validator in &crate::default_runner().validators {
                let feed = feed.clone();
                let shapes = feed.shapes.as_ref().unwrap();
                assert_eq!((shapes.len(), shapes.is_written_out()), (3, false));
                validator.validate(&feed, &mut NoticeContainer::new());
                if shapes.is_written_out() {
                    writing.insert(validator.name());
                }
            }
        }
        assert_eq!(writing, ["shape_to_stop_matching"].into());
    }

    fn dummy_feed() -> GtfsFeed {
        GtfsFeed {
            agency: empty_table(),
            stops: empty_table().into(),
            routes: empty_table().into(),
            trips: empty_table().into(),
            stop_times: empty_table().into(),
            calendar: None,
            calendar_dates: None,
            fare_attributes: None,
            fare_rules: None,
            fare_media: None,
            fare_products: None,
            fare_leg_rules: None,
            fare_transfer_rules: None,
            fare_leg_join_rules: None,
            areas: None,
            stop_areas: None,
            timeframes: None,
            rider_categories: None,
            shapes: None,
            frequencies: None,
            transfers: None,
            location_groups: None,
            location_group_stops: None,
            locations: None,
            booking_rules: None,
            feed_info: None,
            attributions: None,
            levels: None,
            pathways: None,
            translations: None,
            licenses: None,
            networks: None,
            stop_times_by_trip: std::collections::HashMap::new(),
            route_networks: None,
            pool: crate::StringPool::new(),
            table_statuses: std::collections::HashMap::new(),
            trip_order: Default::default(),
        }
    }

    fn empty_table<T>() -> crate::CsvTable<T> {
        crate::CsvTable {
            headers: Vec::new(),
            rows: Vec::new(),
            row_numbers: Vec::new(),
        }
    }
}

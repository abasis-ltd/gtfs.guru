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

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use chrono::NaiveDate;
#[cfg(not(target_arch = "wasm32"))]
use chrono::Utc;

thread_local! {
    static VALIDATION_DATE: Cell<Option<NaiveDate>> = const { Cell::new(None) };
    static VALIDATION_COUNTRY_CODE: RefCell<Option<String>> = const { RefCell::new(None) };
    static GOOGLE_RULES_ENABLED: Cell<bool> = const { Cell::new(false) };
    static THOROUGH_MODE: Cell<bool> = const { Cell::new(false) };
    static NOTICE_GROUP_LIMIT: Cell<Option<usize>> = const { Cell::new(None) };
    static CANCELLATION: RefCell<Option<CancellationToken>> = const { RefCell::new(None) };
}

static PERFORMANCE_LOGS_ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_performance_logs_enabled(enabled: bool) -> bool {
    PERFORMANCE_LOGS_ENABLED.swap(enabled, Ordering::SeqCst)
}

pub fn performance_logs_enabled() -> bool {
    PERFORMANCE_LOGS_ENABLED.load(Ordering::Relaxed)
}

pub struct ValidationDateGuard {
    previous: Option<NaiveDate>,
}

impl Drop for ValidationDateGuard {
    fn drop(&mut self) {
        VALIDATION_DATE.with(|cell| cell.set(self.previous));
    }
}

pub fn set_validation_date(date: Option<NaiveDate>) -> ValidationDateGuard {
    let previous = VALIDATION_DATE.with(|cell| {
        let previous = cell.get();
        cell.set(date);
        previous
    });
    ValidationDateGuard { previous }
}

pub fn validation_date() -> NaiveDate {
    VALIDATION_DATE.with(|cell| {
        cell.get().unwrap_or_else(|| {
            #[cfg(target_arch = "wasm32")]
            {
                // Fallback for WASM where Utc::now() might panic without wasm-bindgen feature
                chrono::NaiveDate::from_ymd_opt(2024, 1, 1).unwrap()
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                Utc::now().date_naive()
            }
        })
    })
}

pub struct ValidationCountryCodeGuard {
    previous: Option<String>,
}

impl Drop for ValidationCountryCodeGuard {
    fn drop(&mut self) {
        VALIDATION_COUNTRY_CODE.with(|cell| {
            *cell.borrow_mut() = self.previous.take();
        });
    }
}

pub fn set_validation_country_code(code: Option<String>) -> ValidationCountryCodeGuard {
    let previous = VALIDATION_COUNTRY_CODE.with(|cell| {
        let previous = cell.borrow().clone();
        *cell.borrow_mut() = code;
        previous
    });
    ValidationCountryCodeGuard { previous }
}

pub fn validation_country_code() -> Option<String> {
    VALIDATION_COUNTRY_CODE.with(|cell| cell.borrow().clone())
}

pub struct ValidationGoogleRulesGuard {
    previous: bool,
}

impl Drop for ValidationGoogleRulesGuard {
    fn drop(&mut self) {
        GOOGLE_RULES_ENABLED.with(|cell| cell.set(self.previous));
    }
}

pub fn set_google_rules_enabled(enabled: bool) -> ValidationGoogleRulesGuard {
    let previous = GOOGLE_RULES_ENABLED.with(|cell| {
        let previous = cell.get();
        cell.set(enabled);
        previous
    });
    ValidationGoogleRulesGuard { previous }
}

pub fn google_rules_enabled() -> bool {
    GOOGLE_RULES_ENABLED.with(|cell| cell.get())
}

pub struct ThoroughModeGuard {
    previous: bool,
}

impl Drop for ThoroughModeGuard {
    fn drop(&mut self) {
        THOROUGH_MODE.with(|cell| cell.set(self.previous));
    }
}

pub fn set_thorough_mode_enabled(enabled: bool) -> ThoroughModeGuard {
    let previous = THOROUGH_MODE.with(|cell| {
        let previous = cell.get();
        cell.set(enabled);
        previous
    });
    ThoroughModeGuard { previous }
}

pub fn thorough_mode_enabled() -> bool {
    THOROUGH_MODE.with(|cell| cell.get())
}

pub struct NoticeGroupLimitGuard {
    previous: Option<usize>,
}

impl Drop for NoticeGroupLimitGuard {
    fn drop(&mut self) {
        NOTICE_GROUP_LIMIT.with(|cell| cell.set(self.previous));
    }
}

/// Caps how many notices a `NoticeContainer` stores per (code, severity)
/// group. Exact totals are still tracked for every group; only the stored
/// samples are bounded. `None` (the default) stores everything.
pub fn set_notice_group_limit(limit: Option<usize>) -> NoticeGroupLimitGuard {
    let previous = NOTICE_GROUP_LIMIT.with(|cell| {
        let previous = cell.get();
        cell.set(limit);
        previous
    });
    NoticeGroupLimitGuard { previous }
}

pub fn notice_group_limit() -> Option<usize> {
    NOTICE_GROUP_LIMIT.with(|cell| cell.get())
}

/// Cooperative cancellation for one validation run.
///
/// Clones share one flag. A host (the web server's processing timeout) keeps a
/// clone and calls [`cancel`](Self::cancel); the run sees it through
/// [`is_cancelled`] at the points that check it: before each table load and in
/// the loops over its rows, before each validator, and in the long loops of the
/// rules. A run that is never cancelled is unaffected, so results of runs that
/// finish are the same with or without a token.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

pub struct CancellationGuard {
    previous: Option<CancellationToken>,
}

impl Drop for CancellationGuard {
    fn drop(&mut self) {
        CANCELLATION.with(|cell| {
            *cell.borrow_mut() = self.previous.take();
        });
    }
}

/// Installs `token` as this thread's cancellation signal. Worker threads get
/// it the same way as the other context values (captured, then re-applied).
pub fn set_cancellation_token(token: Option<CancellationToken>) -> CancellationGuard {
    let previous = CANCELLATION.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), token));
    CancellationGuard { previous }
}

pub fn cancellation_token() -> Option<CancellationToken> {
    CANCELLATION.with(|cell| cell.borrow().clone())
}

/// Whether this thread's run has been cancelled. Cheap enough for loops that
/// check it every few hundred iterations; `false` when no token is set.
pub fn is_cancelled() -> bool {
    CANCELLATION.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
    })
}

/// Items a long loop takes between two looks at [`is_cancelled`].
const ITEMS_PER_CANCELLATION_CHECK: usize = 4096;

/// The items of a long loop, ending early once this thread's run is cancelled.
/// What the loop collected is then incomplete and must not be judged.
pub(crate) fn until_cancelled<I: IntoIterator>(items: I) -> impl Iterator<Item = I::Item> {
    items
        .into_iter()
        .enumerate()
        .take_while(|(index, _)| index % ITEMS_PER_CANCELLATION_CHECK != 0 || !is_cancelled())
        .map(|(_, item)| item)
}

#[derive(Clone, Debug)]
pub struct ValidationContextState {
    pub date: NaiveDate,
    pub country_code: Option<String>,
    pub google_rules: bool,
    pub thorough_mode: bool,
    pub notice_group_limit: Option<usize>,
    pub cancellation: Option<CancellationToken>,
}

impl ValidationContextState {
    pub fn capture() -> Self {
        Self {
            date: validation_date(),
            country_code: validation_country_code(),
            google_rules: google_rules_enabled(),
            thorough_mode: thorough_mode_enabled(),
            notice_group_limit: notice_group_limit(),
            cancellation: cancellation_token(),
        }
    }

    pub fn apply(
        &self,
    ) -> (
        ValidationDateGuard,
        ValidationCountryCodeGuard,
        ValidationGoogleRulesGuard,
        ThoroughModeGuard,
        NoticeGroupLimitGuard,
        CancellationGuard,
    ) {
        (
            set_validation_date(Some(self.date)),
            set_validation_country_code(self.country_code.clone()),
            set_google_rules_enabled(self.google_rules),
            set_thorough_mode_enabled(self.thorough_mode),
            set_notice_group_limit(self.notice_group_limit),
            set_cancellation_token(self.cancellation.clone()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_loop_ends_at_the_next_check() {
        let token = CancellationToken::new();
        let _guard = set_cancellation_token(Some(token.clone()));
        assert_eq!(until_cancelled(0..10_000).count(), 10_000);

        let mut items = 0;
        for item in until_cancelled(0..) {
            if item == ITEMS_PER_CANCELLATION_CHECK {
                token.cancel();
            }
            items += 1;
        }
        assert_eq!(items, 2 * ITEMS_PER_CANCELLATION_CHECK);
        assert_eq!(until_cancelled(0..10).count(), 0);
    }
}

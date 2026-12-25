//! The days a service runs on, kept as ranges instead of lists of days.
//!
//! A calendar.txt row stays one [`DaySpan`] however long it is, and
//! calendar_dates.txt splits a span only where it changes it. Rules compare and
//! count spans, so their work does not depend on the length of a range.

use chrono::{Datelike, NaiveDate};

use gtfs_guru_model::{Calendar, GtfsDate, ServiceAvailability};

/// Running days of a service: `first`, `last` and every day between them that
/// falls on one of `weekdays`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaySpan {
    pub first: NaiveDate,
    pub last: NaiveDate,
    /// One bit per weekday, starting with Monday.
    pub weekdays: u8,
}

impl DaySpan {
    /// The days of `from..=to` that fall on one of `weekdays`, if there are any.
    pub fn within(from: NaiveDate, to: NaiveDate, weekdays: u8) -> Option<Self> {
        let runs = |date: &NaiveDate| weekdays & weekday_bit(*date) != 0;
        // Seven days in a row hold every weekday.
        let mut forwards = from.iter_days().take(7).take_while(|date| *date <= to);
        let mut backwards = std::iter::successors(Some(to), NaiveDate::pred_opt).take(7);
        Some(Self {
            first: forwards.find(runs)?,
            last: backwards.find(runs)?,
            weekdays,
        })
    }
}

/// What calendar.txt and calendar_dates.txt say about one service.
///
/// Rules differ in how they read odd rows, such as an end date before the start
/// date or two exceptions for one date, so each rule decides what it adds.
#[derive(Debug, Clone, Default)]
pub struct ServiceDays {
    ranges: Vec<(NaiveDate, NaiveDate, u8)>,
    exceptions: Vec<(NaiveDate, bool)>,
}

impl ServiceDays {
    /// Adds `weekdays` from `start` to `end`, both included. A range that ends
    /// before it starts has no days.
    pub fn add_range(&mut self, start: NaiveDate, end: NaiveDate, weekdays: u8) {
        if start <= end && weekdays != 0 {
            self.ranges.push((start, end, weekdays));
        }
    }

    /// Lets the service run, or not run, on `date` whatever its ranges say. The
    /// last call for a date decides it.
    pub fn set_date(&mut self, date: NaiveDate, runs: bool) {
        self.exceptions.push((date, runs));
    }

    /// All running days, in order and without overlaps.
    pub fn into_spans(self) -> Vec<DaySpan> {
        let mut exceptions = self.exceptions;
        // The sort is stable, so the last exception for a date stays the last.
        exceptions.sort_by_key(|(date, _)| *date);
        exceptions.dedup_by(|later, kept| {
            let same_date = later.0 == kept.0;
            if same_date {
                kept.1 = later.1;
            }
            same_date
        });

        let mut spans = Vec::new();
        let mut exceptions = exceptions.into_iter().peekable();
        for (mut from, to, weekdays) in merge_ranges(&self.ranges) {
            while let Some((date, runs)) = exceptions.next_if(|(date, _)| *date <= to) {
                if let Some(before) = date.pred_opt() {
                    spans.extend(DaySpan::within(from, before, weekdays));
                }
                if runs {
                    push_day(&mut spans, date);
                }
                from = from.max(date.succ_opt().unwrap_or(date));
            }
            spans.extend(DaySpan::within(from, to, weekdays));
        }
        for (date, _) in exceptions.filter(|(_, runs)| *runs) {
            push_day(&mut spans, date);
        }
        spans
    }
}

/// Appends a running day later than every day in `spans`. It joins the last
/// span if the weekdays of both then still describe every day from the first to
/// the last, so days listed one by one do not take a span each when they repeat
/// weekly.
fn push_day(spans: &mut Vec<DaySpan>, date: NaiveDate) {
    let bit = weekday_bit(date);
    if let Some(span) = spans.last_mut() {
        let weekdays = span.weekdays | bit;
        // Seven days in a row hold every weekday, so a longer gap never fits.
        let gap_fits = span
            .last
            .iter_days()
            .skip(1)
            .take(7)
            .take_while(|day| *day < date)
            .all(|day| weekdays & weekday_bit(day) == 0);
        let span_fits = span.weekdays & bit != 0 || (date - span.first).num_days() < 7;
        if gap_fits && span_fits {
            span.last = date;
            span.weekdays = weekdays;
            return;
        }
    }
    spans.push(DaySpan {
        first: date,
        last: date,
        weekdays: bit,
    });
}

/// Splits overlapping ranges into disjoint, sorted ones that each carry the
/// union of the weekdays of the ranges covering them.
fn merge_ranges(ranges: &[(NaiveDate, NaiveDate, u8)]) -> Vec<(NaiveDate, NaiveDate, u8)> {
    // (date, range starts here?, weekdays): a range covers [start, end + 1).
    let mut events: Vec<(NaiveDate, bool, u8)> = Vec::with_capacity(ranges.len() * 2);
    for &(start, end, weekdays) in ranges {
        events.push((start, true, weekdays));
        if let Some(after_end) = end.succ_opt() {
            events.push((after_end, false, weekdays));
        }
    }
    events.sort_unstable_by_key(|(date, _, _)| *date);

    let mut counts = [0usize; 7];
    let mut merged = Vec::new();
    let mut index = 0;
    while index < events.len() {
        let date = events[index].0;
        while index < events.len() && events[index].0 == date {
            let (_, starts, weekdays) = events[index];
            for (bit, count) in counts.iter_mut().enumerate() {
                if weekdays & (1 << bit) != 0 {
                    if starts {
                        *count += 1;
                    } else {
                        *count -= 1;
                    }
                }
            }
            index += 1;
        }
        let weekdays = counts
            .iter()
            .enumerate()
            .filter(|(_, count)| **count > 0)
            .fold(0u8, |weekdays, (bit, _)| weekdays | (1 << bit));
        let (Some(next), true) = (events.get(index).map(|event| event.0), weekdays != 0) else {
            continue;
        };
        if let Some(until) = next.pred_opt() {
            merged.push((date, until, weekdays));
        }
    }
    merged
}

/// The weekdays a calendar.txt row runs on, as in [`DaySpan::weekdays`].
pub fn running_weekdays(service: &Calendar) -> u8 {
    [
        service.monday,
        service.tuesday,
        service.wednesday,
        service.thursday,
        service.friday,
        service.saturday,
        service.sunday,
    ]
    .iter()
    .enumerate()
    .filter(|(_, availability)| **availability == ServiceAvailability::Available)
    .fold(0, |weekdays, (bit, _)| weekdays | (1 << bit))
}

fn weekday_bit(date: NaiveDate) -> u8 {
    1 << date.weekday().num_days_from_monday()
}

pub fn naive_date(date: GtfsDate) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(date.year(), date.month() as u32, date.day() as u32)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::{BTreeSet, HashMap};

    use super::*;
    use crate::{CsvTable, GtfsFeed};
    use gtfs_guru_model::{CalendarDate, ExceptionType, StringId};

    /// A reproducible sequence of pseudo-random numbers.
    pub(crate) struct Random(u64);

    impl Random {
        pub(crate) fn new(seed: u64) -> Self {
            Self(seed.wrapping_mul(0x2545_f491_4f6c_dd1d) | 1)
        }

        pub(crate) fn below(&mut self, bound: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) % bound
        }
    }

    pub(crate) const SERVICE_IDS: [&str; 4] = ["", "S1", "S2", "S3"];

    /// A feed with a few short, often odd calendar rows: an end before the
    /// start, no weekdays, a service in several rows, several exceptions for a
    /// date, unknown exception types, the first and the last year of a date.
    pub(crate) fn feed_with_odd_calendars(random: &mut Random) -> GtfsFeed {
        let mut feed = GtfsFeed::default();
        let (year, month, day) =
            [(0, 1, 1), (1969, 12, 1), (2024, 2, 1), (9999, 11, 1)][random.below(4) as usize];
        let base = NaiveDate::from_ymd_opt(year, month, day).unwrap();
        let date = |random: &mut Random| {
            let date = base + chrono::Duration::days(random.below(80) as i64);
            let last = NaiveDate::from_ymd_opt(9999, 12, 31).unwrap();
            GtfsDate::parse(&date.min(last).format("%Y%m%d").to_string()).unwrap()
        };
        let service = |random: &mut Random| SERVICE_IDS[random.below(4) as usize];

        let calendar_rows = (0..random.below(6))
            .map(|_| {
                // Few weekdays make long gaps likely.
                let weekdays = match random.below(4) {
                    0 => 0,
                    1 => 1 << random.below(7),
                    2 => (1 << random.below(7)) | (1 << random.below(7)),
                    _ => random.below(128),
                };
                let runs = |weekday: u32| match weekdays & (1 << weekday) {
                    0 => ServiceAvailability::Unavailable,
                    _ => ServiceAvailability::Available,
                };
                Calendar {
                    service_id: feed.pool.intern(service(random)),
                    monday: runs(0),
                    tuesday: runs(1),
                    wednesday: runs(2),
                    thursday: runs(3),
                    friday: runs(4),
                    saturday: runs(5),
                    sunday: runs(6),
                    start_date: date(random),
                    end_date: date(random),
                }
            })
            .collect();
        let calendar_date_rows = (0..random.below(20))
            .map(|_| CalendarDate {
                service_id: feed.pool.intern(service(random)),
                date: date(random),
                exception_type: match random.below(5) {
                    0 => ExceptionType::Other,
                    1 | 2 => ExceptionType::Added,
                    _ => ExceptionType::Removed,
                },
            })
            .collect();
        feed.calendar = Some(CsvTable {
            rows: calendar_rows,
            ..Default::default()
        });
        feed.calendar_dates = Some(CsvTable {
            rows: calendar_date_rows,
            ..Default::default()
        });
        feed
    }

    pub(crate) fn runs_on(service: &Calendar, date: NaiveDate) -> bool {
        running_weekdays(service) & weekday_bit(date) != 0
    }

    /// The dates of each service, found by stepping through every day of every
    /// calendar.txt row and then applying the exceptions one by one.
    pub(crate) fn dates_day_by_day(
        feed: &GtfsFeed,
        inverted_rows_run_on_their_start_date: bool,
    ) -> HashMap<StringId, BTreeSet<NaiveDate>> {
        let mut dates_by_service: HashMap<StringId, BTreeSet<NaiveDate>> = HashMap::new();
        for row in &feed.calendar.as_ref().unwrap().rows {
            let mut date = naive_date(row.start_date).unwrap();
            let mut end = naive_date(row.end_date).unwrap();
            if inverted_rows_run_on_their_start_date {
                end = end.max(date);
            }
            let dates = dates_by_service.entry(row.service_id).or_default();
            while date <= end {
                if runs_on(row, date) {
                    dates.insert(date);
                }
                date = date.succ_opt().unwrap();
            }
        }
        for row in &feed.calendar_dates.as_ref().unwrap().rows {
            let date = naive_date(row.date).unwrap();
            let dates = dates_by_service.entry(row.service_id).or_default();
            match row.exception_type {
                ExceptionType::Added => {
                    dates.insert(date);
                }
                ExceptionType::Removed => {
                    dates.remove(&date);
                }
                ExceptionType::Other => {}
            }
        }
        dates_by_service
    }

    /// Every date of `spans`; checks that they are in order and that both ends
    /// of a span are running days.
    fn dates_of(spans: &[DaySpan]) -> Vec<NaiveDate> {
        let mut dates = Vec::new();
        for span in spans {
            assert!(dates.last().is_none_or(|last| *last < span.first));
            let runs = |date: &NaiveDate| span.weekdays & weekday_bit(*date) != 0;
            assert!(runs(&span.first) && runs(&span.last));
            let days = span.first.iter_days().take_while(|date| *date <= span.last);
            dates.extend(days.filter(runs));
        }
        dates
    }

    #[test]
    fn spans_hold_the_dates_found_day_by_day() {
        for seed in 1..=3000 {
            let feed = feed_with_odd_calendars(&mut Random::new(seed));
            let mut days_by_service: HashMap<StringId, ServiceDays> = HashMap::new();
            for row in &feed.calendar.as_ref().unwrap().rows {
                days_by_service
                    .entry(row.service_id)
                    .or_default()
                    .add_range(
                        naive_date(row.start_date).unwrap(),
                        naive_date(row.end_date).unwrap(),
                        running_weekdays(row),
                    );
            }
            for row in &feed.calendar_dates.as_ref().unwrap().rows {
                let days = days_by_service.entry(row.service_id).or_default();
                match row.exception_type {
                    ExceptionType::Added => days.set_date(naive_date(row.date).unwrap(), true),
                    ExceptionType::Removed => days.set_date(naive_date(row.date).unwrap(), false),
                    ExceptionType::Other => {}
                }
            }
            for (service_id, dates) in dates_day_by_day(&feed, false) {
                let spans = days_by_service.remove(&service_id).unwrap().into_spans();
                assert!(
                    dates.into_iter().eq(dates_of(&spans)),
                    "seed {seed}: {spans:?}"
                );
            }
        }
    }

    #[test]
    fn a_long_range_stays_one_span() {
        let first = NaiveDate::from_ymd_opt(0, 1, 1).unwrap();
        let last = NaiveDate::from_ymd_opt(9999, 12, 31).unwrap();
        let mut days = ServiceDays::default();
        days.add_range(first, last, 0b111_1111);
        assert_eq!(
            days.into_spans(),
            [DaySpan::within(first, last, 0b111_1111).unwrap()]
        );
    }

    #[test]
    fn dates_that_repeat_weekly_share_a_span() {
        let monday = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let day = |days: i64| monday + chrono::Duration::days(days);
        let mut days = ServiceDays::default();
        for week in 0..10 {
            days.set_date(day(week * 7), true);
            days.set_date(day(week * 7 + 2), true);
        }
        // The eleventh week runs on another day.
        days.set_date(day(73), true);
        assert_eq!(
            days.into_spans(),
            [
                DaySpan::within(day(0), day(65), 0b101).unwrap(),
                DaySpan::within(day(73), day(73), 0b1000).unwrap(),
            ]
        );
    }
}

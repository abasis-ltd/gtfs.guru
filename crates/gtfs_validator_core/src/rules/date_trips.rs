use std::collections::{BTreeMap, HashMap};

use chrono::{Datelike, Duration, NaiveDate};

use crate::feed::{CALENDAR_DATES_FILE, CALENDAR_FILE, FREQUENCIES_FILE, TRIPS_FILE};
use crate::service_days::{naive_date, running_weekdays, DaySpan, ServiceDays};
use crate::validation_context::until_cancelled;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::ExceptionType;

const CODE_TRIP_COVERAGE_NOT_ACTIVE_FOR_NEXT_7_DAYS: &str =
    "trip_coverage_not_active_for_next7_days";
const MAX_SERVICE_DATE_TRIP_COUNT_RATIO: f64 = 0.90;
const MAX_SERVICE_DATE_TRIP_COUNT_LIMIT: usize = 30;
const MAJORITY_TRIP_COUNT_RATIO: f64 = 0.75;

#[derive(Debug, Default)]
pub struct DateTripsValidator;

impl Validator for DateTripsValidator {
    fn name(&self) -> &'static str {
        "date_trips"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        if feed.table_has_errors(TRIPS_FILE)
            || feed.table_has_errors(CALENDAR_FILE)
            || feed.table_has_errors(CALENDAR_DATES_FILE)
            || feed.table_has_errors(FREQUENCIES_FILE)
        {
            return;
        }

        let trip_counts = count_trips_for_each_service_date(
            count_trips_for_each_service(feed),
            build_service_dates(feed),
        );
        if crate::is_cancelled() {
            return;
        }
        let Some((majority_start, majority_end)) = compute_majority_service_coverage(&trip_counts)
        else {
            return;
        };

        let validation_date = crate::validation_date();
        let validation_date_plus_seven_days = validation_date + Duration::days(7);

        if majority_start > validation_date || majority_end < validation_date_plus_seven_days {
            notices.push(trip_coverage_notice(
                validation_date,
                majority_start,
                majority_end,
            ));
        }
    }
}

fn trip_coverage_notice(
    validation_date: NaiveDate,
    majority_start: NaiveDate,
    majority_end: NaiveDate,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        CODE_TRIP_COVERAGE_NOT_ACTIVE_FOR_NEXT_7_DAYS,
        NoticeSeverity::Warning,
        "trip coverage is not active for the next 7 days",
    );
    notice.insert_context_field("currentDate", format_date_yyyymmdd(validation_date));
    notice.insert_context_field(
        "serviceWindowStartDate",
        format_date_yyyymmdd(majority_start),
    );
    notice.insert_context_field("serviceWindowEndDate", format_date_yyyymmdd(majority_end));
    notice.field_order = vec![
        "currentDate".into(),
        "serviceWindowStartDate".into(),
        "serviceWindowEndDate".into(),
    ];
    notice
}

fn format_date_yyyymmdd(date: NaiveDate) -> String {
    date.format("%Y%m%d").to_string()
}

/// Dates from `first` to `last` between which no service starts or stops, so the
/// trips of a date only depend on its weekday.
struct TripCounts {
    first: NaiveDate,
    last: NaiveDate,
    /// Trips on each weekday, starting with Monday; `None` if no service runs.
    by_weekday: [Option<i32>; 7],
}

impl TripCounts {
    /// `(trips, dates with that many trips)` for each weekday with service.
    fn date_counts(&self) -> impl Iterator<Item = (i32, usize)> + '_ {
        let days = (self.last - self.first).num_days() as usize + 1;
        let first_weekday = self.first.weekday().num_days_from_monday() as usize;
        self.by_weekday
            .iter()
            .enumerate()
            .filter_map(move |(weekday, trips)| {
                let days_before = (7 + weekday - first_weekday) % 7;
                Some(((*trips)?, (days + 6 - days_before) / 7))
            })
            .filter(|(_, dates)| *dates > 0)
    }

    /// The dates with service and at least `min_trips` trips.
    fn dates_with(&self, min_trips: i32) -> Option<DaySpan> {
        let weekdays = self
            .by_weekday
            .iter()
            .enumerate()
            .filter(|(_, trips)| trips.is_some_and(|trips| trips >= min_trips))
            .fold(0, |weekdays, (weekday, _)| weekdays | (1 << weekday));
        DaySpan::within(self.first, self.last, weekdays)
    }
}

fn compute_majority_service_coverage(trip_counts: &[TripCounts]) -> Option<(NaiveDate, NaiveDate)> {
    let mut sorted_counts: Vec<(i32, usize)> = trip_counts
        .iter()
        .flat_map(TripCounts::date_counts)
        .collect();
    sorted_counts.sort_unstable();
    let service_dates: usize = sorted_counts.iter().map(|(_, dates)| dates).sum();
    let max_service_date_index = usize::max(
        (service_dates as f64 * MAX_SERVICE_DATE_TRIP_COUNT_RATIO) as usize,
        service_dates.saturating_sub(MAX_SERVICE_DATE_TRIP_COUNT_LIMIT),
    );
    let mut dates_so_far = 0;
    let max_service_date_trips = sorted_counts.iter().find_map(|(trips, dates)| {
        dates_so_far += dates;
        (dates_so_far > max_service_date_index).then_some(*trips)
    })?;
    let majority_trip_count_threshold =
        (MAJORITY_TRIP_COUNT_RATIO * max_service_date_trips as f64) as i32;

    // Trip counts below zero can put the threshold above every date; then all
    // dates with service count.
    [majority_trip_count_threshold, i32::MIN]
        .into_iter()
        .find_map(|min_trips| {
            let dates = |counts: &TripCounts| counts.dates_with(min_trips);
            let start = trip_counts.iter().find_map(dates)?.first;
            let end = trip_counts.iter().rev().find_map(dates)?.last;
            Some((start, end))
        })
}

fn count_trips_for_each_service(feed: &GtfsFeed) -> HashMap<gtfs_guru_model::StringId, i32> {
    let mut frequencies_by_trip: HashMap<
        gtfs_guru_model::StringId,
        Vec<&gtfs_guru_model::Frequency>,
    > = HashMap::new();
    if let Some(frequencies) = &feed.frequencies {
        for frequency in until_cancelled(&frequencies.rows) {
            let trip_id = frequency.trip_id;
            if trip_id.0 == 0 {
                continue;
            }
            frequencies_by_trip
                .entry(trip_id)
                .or_default()
                .push(frequency);
        }
    }

    let mut trip_count_by_service_id: HashMap<gtfs_guru_model::StringId, i32> = HashMap::new();
    for trip in until_cancelled(&feed.trips.rows) {
        let trip_id = trip.trip_id;
        if trip_id.0 == 0 {
            continue;
        }
        let service_id = trip.service_id;
        if service_id.0 == 0 {
            continue;
        }
        let trip_count = compute_trip_count(trip_id, &frequencies_by_trip);
        *trip_count_by_service_id.entry(service_id).or_insert(0) += trip_count;
    }
    trip_count_by_service_id
}

fn count_trips_for_each_service_date(
    trip_count_by_service_id: HashMap<gtfs_guru_model::StringId, i32>,
    mut service_dates: HashMap<gtfs_guru_model::StringId, ServiceDays>,
) -> Vec<TripCounts> {
    // Services and trips that start running on each weekday from a date on. A
    // service stops the day after the last day of a span.
    let mut changes: BTreeMap<NaiveDate, [(i32, i32); 7]> = BTreeMap::new();
    for (service_id, trip_count) in trip_count_by_service_id {
        let Some(days) = service_dates.remove(&service_id) else {
            continue;
        };
        for span in days.into_spans() {
            let day_after = span.last + Duration::days(1);
            for (date, services, trips) in [
                (span.first, 1, trip_count),
                (day_after, -1, trip_count.wrapping_neg()),
            ] {
                let change = changes.entry(date).or_default();
                for (weekday, change) in change.iter_mut().enumerate() {
                    if span.weekdays & (1 << weekday) != 0 {
                        change.0 += services;
                        change.1 = change.1.wrapping_add(trips);
                    }
                }
            }
        }
    }

    let mut running = [(0, 0i32); 7];
    let mut trip_counts = Vec::new();
    let mut changes = changes.into_iter().peekable();
    while let Some((first, change)) = changes.next() {
        for (running, change) in running.iter_mut().zip(change) {
            running.0 += change.0;
            running.1 = running.1.wrapping_add(change.1);
        }
        // Nothing runs from the last change on.
        if let Some((next, _)) = changes.peek() {
            trip_counts.push(TripCounts {
                first,
                last: *next - Duration::days(1),
                by_weekday: running.map(|(services, trips)| (services > 0).then_some(trips)),
            });
        }
    }
    trip_counts
}

fn compute_trip_count(
    trip_id: gtfs_guru_model::StringId,
    frequencies_by_trip: &HashMap<gtfs_guru_model::StringId, Vec<&gtfs_guru_model::Frequency>>,
) -> i32 {
    let Some(frequencies) = frequencies_by_trip.get(&trip_id) else {
        return 1;
    };

    if frequencies.is_empty() {
        return 1;
    }

    let mut trip_count = 0;
    for frequency in frequencies {
        trip_count += 1;
        if frequency.headway_secs > 0 {
            let headway_secs = frequency.headway_secs as i32;
            let span_secs =
                frequency.end_time.total_seconds() - frequency.start_time.total_seconds();
            trip_count += (span_secs - 1) / headway_secs;
        }
    }
    trip_count
}

fn build_service_dates(feed: &GtfsFeed) -> HashMap<gtfs_guru_model::StringId, ServiceDays> {
    let mut dates_by_service: HashMap<gtfs_guru_model::StringId, ServiceDays> = HashMap::new();

    if let Some(calendar) = &feed.calendar {
        for row in until_cancelled(&calendar.rows) {
            let Some(start_date) = naive_date(row.start_date) else {
                continue;
            };
            let Some(end_date) = naive_date(row.end_date) else {
                continue;
            };

            let service_id = row.service_id;
            if service_id.0 == 0 {
                continue;
            }
            // A row that ends before it starts counts as its start date.
            dates_by_service.entry(service_id).or_default().add_range(
                start_date,
                end_date.max(start_date),
                running_weekdays(row),
            );
        }
    }

    if let Some(calendar_dates) = &feed.calendar_dates {
        for row in until_cancelled(&calendar_dates.rows) {
            let Some(date) = naive_date(row.date) else {
                continue;
            };
            let service_id = row.service_id;
            if service_id.0 == 0 {
                continue;
            }
            let entry = dates_by_service.entry(service_id).or_default();
            match row.exception_type {
                ExceptionType::Added => {
                    entry.set_date(date, true);
                }
                ExceptionType::Removed => {
                    entry.set_date(date, false);
                }
                _ => {}
            }
        }
    }

    dates_by_service
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::service_days::tests::{
        dates_day_by_day, feed_with_odd_calendars, Random, SERVICE_IDS,
    };
    use crate::CsvTable;
    use gtfs_guru_model::GtfsTime;

    #[test]
    fn test_date_trips_no_coverage() {
        let mut feed = GtfsFeed::default();
        feed.trips = CsvTable {
            rows: vec![gtfs_guru_model::Trip {
                trip_id: feed.pool.intern("T1"),
                service_id: feed.pool.intern("S1"),
                ..Default::default()
            }],
            ..Default::default()
        }
        .into();
        let _guard = crate::set_validation_date(Some(NaiveDate::from_ymd_opt(2025, 1, 1).unwrap()));

        let mut notices = NoticeContainer::new();
        DateTripsValidator.validate(&feed, &mut notices);

        assert_eq!(notices.len(), 0);
    }

    /// Trips per date, counted date by date.
    fn count_day_by_day(
        trip_count_by_service_id: &HashMap<gtfs_guru_model::StringId, i32>,
        service_dates: &HashMap<gtfs_guru_model::StringId, BTreeSet<NaiveDate>>,
    ) -> BTreeMap<NaiveDate, i32> {
        let mut trip_count_by_date: BTreeMap<NaiveDate, i32> = BTreeMap::new();
        for (service_id, trip_count) in trip_count_by_service_id {
            for date in service_dates.get(service_id).into_iter().flatten() {
                *trip_count_by_date.entry(*date).or_insert(0) += trip_count;
            }
        }
        trip_count_by_date
    }

    /// The coverage computed from a list of all dates.
    fn coverage_day_by_day(
        trip_count_by_date: &BTreeMap<NaiveDate, i32>,
    ) -> Option<(NaiveDate, NaiveDate)> {
        if trip_count_by_date.is_empty() {
            return None;
        }

        let mut sorted_counts: Vec<i32> = trip_count_by_date.values().copied().collect();
        sorted_counts.sort_unstable();
        let max_service_date_index = usize::max(
            (sorted_counts.len() as f64 * MAX_SERVICE_DATE_TRIP_COUNT_RATIO) as usize,
            sorted_counts
                .len()
                .saturating_sub(MAX_SERVICE_DATE_TRIP_COUNT_LIMIT),
        );
        let majority_trip_count_threshold =
            (MAJORITY_TRIP_COUNT_RATIO * sorted_counts[max_service_date_index] as f64) as i32;

        let mut majority_start = *trip_count_by_date.keys().next().expect("non-empty map");
        let mut majority_end = *trip_count_by_date
            .keys()
            .next_back()
            .expect("non-empty map");

        for (date, count) in trip_count_by_date.iter() {
            if *count >= majority_trip_count_threshold {
                majority_start = *date;
                break;
            }
        }

        for (date, count) in trip_count_by_date.iter().rev() {
            if *count >= majority_trip_count_threshold {
                majority_end = *date;
                break;
            }
        }

        Some((majority_start, majority_end))
    }

    #[test]
    fn trip_counts_and_coverage_match_day_by_day_counting() {
        for seed in 1..=3000 {
            let mut random = Random::new(seed);
            let mut feed = feed_with_odd_calendars(&mut random);
            feed.trips.rows = (0..random.below(12))
                .map(|index| gtfs_guru_model::Trip {
                    trip_id: feed.pool.intern(&format!("T{index}")),
                    service_id: feed.pool.intern(SERVICE_IDS[random.below(4) as usize]),
                    ..Default::default()
                })
                .collect();
            // An end before the start makes the number of trips negative.
            let frequencies = (0..random.below(4))
                .map(|_| gtfs_guru_model::Frequency {
                    trip_id: feed.pool.intern(&format!("T{}", random.below(12))),
                    start_time: GtfsTime::from_seconds(random.below(7200) as i32),
                    end_time: GtfsTime::from_seconds(random.below(7200) as i32),
                    headway_secs: random.below(3) as u32 * 600,
                    exact_times: None,
                })
                .collect();
            feed.frequencies = Some(CsvTable {
                rows: frequencies,
                ..Default::default()
            });

            let trip_count_by_service_id = count_trips_for_each_service(&feed);
            let expected =
                count_day_by_day(&trip_count_by_service_id, &dates_day_by_day(&feed, true));
            let trip_counts = count_trips_for_each_service_date(
                trip_count_by_service_id,
                build_service_dates(&feed),
            );
            let counted: BTreeMap<NaiveDate, i32> = trip_counts
                .iter()
                .flat_map(|counts| {
                    counts
                        .first
                        .iter_days()
                        .take_while(|date| *date <= counts.last)
                        .filter_map(|date| {
                            let weekday = date.weekday().num_days_from_monday() as usize;
                            Some((date, counts.by_weekday[weekday]?))
                        })
                })
                .collect();
            assert_eq!(counted, expected, "seed {seed}");
            assert_eq!(
                compute_majority_service_coverage(&trip_counts),
                coverage_day_by_day(&expected),
                "seed {seed}"
            );
        }
    }
}

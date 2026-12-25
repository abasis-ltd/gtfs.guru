use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;

use crate::service_days::{naive_date, running_weekdays, DaySpan, ServiceDays};
use crate::validation_context::until_cancelled;
use crate::{GtfsFeed, NoticeContainer, NoticeSeverity, ValidationNotice, Validator};
use gtfs_guru_model::{ExceptionType, StringId};

const MAX_GAP_DAYS: i64 = 13;
const MAX_FUTURE_EXTENT_DAYS: i64 = 2 * 365;
const FEED_WINDOW_THRESHOLD_DAYS: i64 = 14;

#[derive(Debug, Default)]
pub struct ServiceWindowsV8Validator;

impl Validator for ServiceWindowsV8Validator {
    fn name(&self) -> &'static str {
        "service_windows_v8"
    }

    fn validate(&self, feed: &GtfsFeed, notices: &mut NoticeContainer) {
        let active_dates = build_active_dates(feed);
        if crate::is_cancelled() {
            return;
        }
        validate_service_spread(feed, &active_dates, notices);
        if !feed.table_has_errors(crate::feed::CALENDAR_FILE)
            && !feed.table_has_errors(crate::feed::CALENDAR_DATES_FILE)
        {
            validate_feed_window(feed, &active_dates, notices);
        }
        validate_future_feed(feed, notices);
    }
}

fn validate_service_spread(
    feed: &GtfsFeed,
    active_dates: &HashMap<StringId, ServiceActivity>,
    notices: &mut NoticeContainer,
) {
    let Some(calendar) = &feed.calendar else {
        return;
    };
    let mut visited = HashSet::new();
    let today = crate::validation_date();
    for service in &calendar.rows {
        if service.service_id.0 == 0 || !visited.insert(service.service_id) {
            continue;
        }
        let Some(activity) = active_dates.get(&service.service_id) else {
            continue;
        };
        for &(previous_date, date, gap) in &activity.big_gaps {
            let mut notice = ValidationNotice::new(
                "big_gap_in_service",
                NoticeSeverity::Info,
                "service has a gap of more than 13 days between active dates",
            );
            notice
                .insert_context_field("serviceId", feed.pool.resolve(service.service_id).as_str());
            notice.insert_context_field("gapStartDate", previous_date.to_string());
            notice.insert_context_field("gapEndDate", date.to_string());
            notice.insert_context_field("gapDurationDays", gap);
            notice.field_order = vec![
                "serviceId".into(),
                "gapStartDate".into(),
                "gapEndDate".into(),
                "gapDurationDays".into(),
            ];
            notices.push(notice);
        }
        let last_active = activity.last;
        if (last_active - today).num_days() > MAX_FUTURE_EXTENT_DAYS {
            let mut notice = ValidationNotice::new(
                "service_extends_far_in_the_future",
                NoticeSeverity::Info,
                "service end date is more than two years in the future",
            );
            notice
                .insert_context_field("serviceId", feed.pool.resolve(service.service_id).as_str());
            notice.insert_context_field("serviceWindowEndDate", last_active.to_string());
            notice.field_order = vec!["serviceId".into(), "serviceWindowEndDate".into()];
            notices.push(notice);
        }
    }
}

fn validate_feed_window(
    feed: &GtfsFeed,
    active_dates: &HashMap<StringId, ServiceActivity>,
    notices: &mut NoticeContainer,
) {
    // First-appearance order over trips.txt: `StringId` values are assigned by
    // racing parallel CSV workers, so ordering by them (e.g. via a BTreeSet)
    // varies between runs and the capped notice sample keeps a different
    // subset each run.
    let mut seen_service_ids = HashSet::new();
    let service_ids: Vec<_> = feed
        .trips
        .rows
        .iter()
        .filter_map(|trip| {
            (trip.service_id.0 != 0 && seen_service_ids.insert(trip.service_id))
                .then_some(trip.service_id)
        })
        .collect();
    let service_ids = crate::java_order::java_hashmap_iteration_order(&service_ids, |id| {
        crate::java_order::java_string_hash(feed.pool.resolve(*id).as_str())
    });
    let service_windows: Vec<_> = service_ids
        .iter()
        .filter_map(|service_id| {
            let activity = active_dates.get(service_id)?;
            Some((*service_id, activity.first, activity.last))
        })
        .collect();
    let Some(total_start) = service_windows.iter().map(|(_, start, _)| *start).min() else {
        return;
    };
    let total_end = service_windows
        .iter()
        .map(|(_, _, end)| *end)
        .max()
        .unwrap();

    let today = crate::validation_date();
    if total_start > today {
        let mut notice = ValidationNotice::new(
            "future_calendar",
            NoticeSeverity::Info,
            "all services in the feed start in the future",
        );
        notice.insert_context_field("minServiceStartDate", total_start.to_string());
        notice.insert_context_field("currentDate", today.to_string());
        notice.field_order = vec!["minServiceStartDate".into(), "currentDate".into()];
        notices.push(notice);
    }

    let Some(feed_info) = feed.feed_info.as_ref().and_then(|table| table.rows.first()) else {
        return;
    };
    let (Some(feed_start), Some(feed_end)) = (
        feed_info.feed_start_date.and_then(naive_date),
        feed_info.feed_end_date.and_then(naive_date),
    ) else {
        return;
    };

    for (service_id, service_start, service_end) in service_windows {
        let days_before = if service_start < feed_start {
            (feed_start - service_start).num_days()
        } else {
            0
        };
        let days_after = if service_end > feed_end {
            (service_end - feed_end).num_days()
        } else {
            0
        };
        if days_before == 0 && days_after == 0 {
            continue;
        }
        let mut notice = ValidationNotice::new(
            "service_window_outside_feed_period",
            NoticeSeverity::Info,
            "service window is not covered by the feed validity period",
        );
        notice.insert_context_field("serviceId", feed.pool.resolve(service_id).as_str());
        notice.insert_context_field("serviceWindowStartDate", service_start.to_string());
        notice.insert_context_field("serviceWindowEndDate", service_end.to_string());
        notice.insert_context_field("daysBeforeFeedStart", days_before);
        notice.insert_context_field("daysAfterFeedEnd", days_after);
        notice.field_order = vec![
            "serviceId".into(),
            "serviceWindowStartDate".into(),
            "serviceWindowEndDate".into(),
            "daysBeforeFeedStart".into(),
            "daysAfterFeedEnd".into(),
        ];
        notices.push(notice);
    }

    if feed_start < total_start - chrono::Duration::days(FEED_WINDOW_THRESHOLD_DAYS)
        || feed_end > total_end + chrono::Duration::days(FEED_WINDOW_THRESHOLD_DAYS)
    {
        let mut notice = ValidationNotice::new(
            "feed_valid_beyond_total_service_window",
            NoticeSeverity::Info,
            "feed validity extends more than 14 days beyond its service window",
        );
        notice.insert_context_field("feedStartDate", feed_start.to_string());
        notice.insert_context_field("feedEndDate", feed_end.to_string());
        notice.insert_context_field("serviceWindowStartDate", total_start.to_string());
        notice.insert_context_field("serviceWindowEndDate", total_end.to_string());
        notice.field_order = vec![
            "feedStartDate".into(),
            "feedEndDate".into(),
            "serviceWindowStartDate".into(),
            "serviceWindowEndDate".into(),
        ];
        notices.push(notice);
    }
}

fn validate_future_feed(feed: &GtfsFeed, notices: &mut NoticeContainer) {
    let Some(feed_info) = &feed.feed_info else {
        return;
    };
    let Some(min_start) = feed_info
        .rows
        .iter()
        .filter_map(|row| row.feed_start_date.and_then(naive_date))
        .min()
    else {
        return;
    };
    let today = crate::validation_date();
    if min_start <= today {
        return;
    }
    let mut notice = ValidationNotice::new(
        "future_feed",
        NoticeSeverity::Info,
        "feed_info indicates that the feed covers the future only",
    );
    notice.insert_context_field("feedStartDate", min_start.format("%Y%m%d").to_string());
    notice.insert_context_field("currentDate", today.format("%Y%m%d").to_string());
    notice.field_order = vec!["feedStartDate".into(), "currentDate".into()];
    notices.push(notice);
}

/// What the service-window checks need from a service's active dates: the
/// first, the last, and every gap longer than [`MAX_GAP_DAYS`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct ServiceActivity {
    first: NaiveDate,
    last: NaiveDate,
    /// `(previous active date, next active date, inactive days between)`.
    big_gaps: Vec<(NaiveDate, NaiveDate, i64)>,
}

/// Summarises each service's active dates. Inside a span at most six inactive
/// days lie between two of them, so a gap over [`MAX_GAP_DAYS`] only opens
/// between spans.
fn build_active_dates(feed: &GtfsFeed) -> HashMap<StringId, ServiceActivity> {
    let mut days_by_service: HashMap<StringId, ServiceDays> = HashMap::new();
    if let Some(calendar) = &feed.calendar {
        for service in until_cancelled(&calendar.rows) {
            if service.service_id.0 == 0 {
                continue;
            }
            let (Some(start), Some(end)) =
                (naive_date(service.start_date), naive_date(service.end_date))
            else {
                continue;
            };
            // A row that ends before it starts is reported as
            // start_and_end_range_out_of_order and has no days here, as in the
            // canonical v9 ServiceIntervalCache.
            days_by_service
                .entry(service.service_id)
                .or_default()
                .add_range(start, end, running_weekdays(service));
        }
    }

    if let Some(calendar_dates) = &feed.calendar_dates {
        for exception in until_cancelled(&calendar_dates.rows) {
            if exception.service_id.0 == 0 {
                continue;
            }
            let Some(date) = naive_date(exception.date) else {
                continue;
            };
            let days = days_by_service.entry(exception.service_id).or_default();
            match exception.exception_type {
                ExceptionType::Added => days.set_date(date, true),
                ExceptionType::Removed => days.set_date(date, false),
                ExceptionType::Other => {}
            }
        }
    }

    days_by_service
        .into_iter()
        .filter_map(|(service_id, days)| {
            Some((service_id, summarize_activity(&days.into_spans())?))
        })
        .collect()
}

fn summarize_activity(spans: &[DaySpan]) -> Option<ServiceActivity> {
    Some(ServiceActivity {
        first: spans.first()?.first,
        last: spans.last()?.last,
        big_gaps: spans
            .windows(2)
            .map(|pair| (pair[0].last, pair[1].first))
            .map(|(previous, next)| (previous, next, (next - previous).num_days() - 1))
            .filter(|(_, _, gap)| *gap > MAX_GAP_DAYS)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service_days::tests::{dates_day_by_day, feed_with_odd_calendars, Random};
    use crate::CsvTable;
    use gtfs_guru_model::{Calendar, CalendarDate, FeedInfo, GtfsDate, ServiceAvailability, Trip};

    #[test]
    fn emits_all_v8_service_window_notices() {
        let _guard = crate::set_validation_date(Some(NaiveDate::from_ymd_opt(2024, 1, 1).unwrap()));
        let mut feed = GtfsFeed::default();
        let service_id = feed.pool.intern("SVC");
        feed.calendar = Some(CsvTable {
            headers: vec!["service_id".into()],
            rows: vec![Calendar {
                service_id,
                monday: ServiceAvailability::Available,
                tuesday: ServiceAvailability::Available,
                wednesday: ServiceAvailability::Available,
                thursday: ServiceAvailability::Available,
                friday: ServiceAvailability::Available,
                saturday: ServiceAvailability::Available,
                sunday: ServiceAvailability::Available,
                start_date: GtfsDate::parse("20250101").unwrap(),
                end_date: GtfsDate::parse("20270102").unwrap(),
            }],
            row_numbers: vec![2],
        });
        let removed_dates = (2..=20)
            .map(|day| CalendarDate {
                service_id,
                date: GtfsDate::parse(&format!("202501{day:02}")).unwrap(),
                exception_type: ExceptionType::Removed,
            })
            .collect();
        feed.calendar_dates = Some(CsvTable {
            headers: vec!["service_id".into(), "date".into(), "exception_type".into()],
            rows: removed_dates,
            row_numbers: Vec::new(),
        });
        feed.trips.rows = vec![Trip {
            trip_id: feed.pool.intern("T1"),
            service_id,
            ..Default::default()
        }];
        feed.feed_info = Some(CsvTable {
            headers: vec!["feed_start_date".into(), "feed_end_date".into()],
            rows: vec![FeedInfo {
                feed_publisher_name: "Publisher".into(),
                feed_publisher_url: feed.pool.intern("https://example.com"),
                feed_lang: feed.pool.intern("en"),
                feed_start_date: Some(GtfsDate::parse("20250201").unwrap()),
                feed_end_date: Some(GtfsDate::parse("20280101").unwrap()),
                feed_version: None,
                feed_contact_email: None,
                feed_contact_url: None,
                default_lang: None,
            }],
            row_numbers: vec![2],
        });

        let mut notices = NoticeContainer::new();
        ServiceWindowsV8Validator.validate(&feed, &mut notices);
        let codes: HashSet<_> = notices.iter().map(|notice| notice.code.as_str()).collect();

        for expected in [
            "big_gap_in_service",
            "service_extends_far_in_the_future",
            "future_calendar",
            "service_window_outside_feed_period",
            "feed_valid_beyond_total_service_window",
            "future_feed",
        ] {
            assert!(codes.contains(expected), "missing {expected}");
        }

        feed.table_statuses
            .insert(crate::feed::CALENDAR_FILE, crate::TableStatus::ParseError);
        let mut notices = NoticeContainer::new();
        ServiceWindowsV8Validator.validate(&feed, &mut notices);
        let codes: HashSet<_> = notices.iter().map(|n| n.code.as_str()).collect();
        assert!(!codes.contains("future_calendar"));
        assert!(!codes.contains("feed_valid_beyond_total_service_window"));
        assert!(codes.contains("future_feed"));
    }

    #[test]
    fn summary_matches_day_by_day_expansion() {
        for seed in 1..=3000 {
            let feed = feed_with_odd_calendars(&mut Random::new(seed));
            let expected: HashMap<_, _> = dates_day_by_day(&feed, false)
                .into_iter()
                .filter(|(service_id, _)| service_id.0 != 0)
                .filter_map(|(service_id, dates)| {
                    let gaps = dates.iter().zip(dates.iter().skip(1));
                    let activity = ServiceActivity {
                        first: *dates.first()?,
                        last: *dates.last()?,
                        big_gaps: gaps
                            .map(|(from, to)| (*from, *to, (*to - *from).num_days() - 1))
                            .filter(|(_, _, gap)| *gap > MAX_GAP_DAYS)
                            .collect(),
                    };
                    Some((service_id, activity))
                })
                .collect();
            assert_eq!(build_active_dates(&feed), expected, "seed {seed}");
        }
    }

    #[test]
    fn open_ended_calendar_is_summarised_without_expansion() {
        let mut feed = GtfsFeed::default();
        let service_id = feed.pool.intern("SVC");
        feed.calendar = Some(CsvTable {
            headers: vec!["service_id".into()],
            rows: vec![Calendar {
                service_id,
                monday: ServiceAvailability::Available,
                start_date: GtfsDate::parse("20250101").unwrap(),
                end_date: GtfsDate::parse("99991231").unwrap(),
                ..Default::default()
            }],
            row_numbers: Vec::new(),
        });

        let activity = build_active_dates(&feed);
        let summary = &activity[&service_id];
        assert_eq!(summary.first, NaiveDate::from_ymd_opt(2025, 1, 6).unwrap());
        assert_eq!(summary.last, NaiveDate::from_ymd_opt(9999, 12, 27).unwrap());
        assert!(summary.big_gaps.is_empty());
    }
}

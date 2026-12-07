#![forbid(unsafe_code)]

use std::io::Read;

use anyhow::{bail, Context};
use chrono::{DateTime, Utc};
use gtfs_guru_core::{GtfsFeed, NoticeContainer, ValidationOutcome};
use gtfs_guru_report::{
    RealtimeReportSummary, RealtimeStreamRole, RealtimeStreamSummary, ScheduleStatus,
};
use prost::Message;
use sha2::{Digest, Sha256};

#[allow(deprecated)]
mod cross;
#[cfg(feature = "inspect")]
mod inspect;
mod rules;
#[allow(deprecated)] // Existing feeds still publish Alert.active_period.
mod vehicle_geometry;
mod vehicle_ids;

#[cfg(feature = "inspect")]
pub use inspect::{inspect, RecordInspector};
pub use rules::notice_schema;

pub mod proto {
    // The pinned upstream schema uses list indentation that Clippy rejects.
    #![allow(
        deprecated,
        clippy::doc_lazy_continuation,
        clippy::doc_overindented_list_items
    )]
    include!(concat!(env!("OUT_DIR"), "/transit_realtime.rs"));
}

pub const DEFAULT_MAX_AGE: u64 = 90;
pub const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
pub const CROSS_CHECK_COUNT: usize = 14;

pub struct RtFeed {
    message: proto::FeedMessage,
    wire_digest: [u8; 32],
    service_alerts: Option<proto::FeedMessage>,
    source: String,
    fetched_at: DateTime<Utc>,
}

impl RtFeed {
    pub fn from_reader(
        reader: impl Read,
        source: String,
        fetched_at: DateTime<Utc>,
    ) -> anyhow::Result<Self> {
        let bytes = read_snapshot(reader)?;
        Self::decode(&bytes, source, fetched_at)
    }

    /// Keep a reflective view of the original bytes only when rendering HTML.
    #[cfg(feature = "inspect")]
    pub fn read_for_report(
        reader: impl Read,
        source: String,
        fetched_at: DateTime<Utc>,
        include_records: bool,
    ) -> anyhow::Result<(Self, Option<RecordInspector>)> {
        let bytes = read_snapshot(reader)?;
        let feed = Self::decode(&bytes, source, fetched_at)?;
        let records = include_records
            .then(|| RecordInspector::decode(&bytes))
            .transpose()?;
        Ok((feed, records))
    }

    fn decode(bytes: &[u8], source: String, fetched_at: DateTime<Utc>) -> anyhow::Result<Self> {
        let message =
            proto::FeedMessage::decode(bytes).context("decode GTFS-Realtime FeedMessage")?;
        Ok(Self {
            wire_digest: Sha256::digest(bytes).into(),
            message,
            service_alerts: None,
            source,
            fetched_at,
        })
    }

    /// Use a companion snapshot's Service Alerts as context for vehicle geometry.
    pub fn with_service_alerts(mut self, alerts: Self) -> Self {
        self.service_alerts = Some(alerts.message);
        self
    }
}

fn read_snapshot(reader: impl Read) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_MESSAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .context("read GTFS-Realtime message")?;
    if bytes.len() > MAX_MESSAGE_BYTES {
        bail!("GTFS-Realtime message exceeds the {MAX_MESSAGE_BYTES}-byte limit");
    }
    Ok(bytes)
}

pub struct RtOutcome {
    pub schedule: Option<GtfsFeed>,
    pub notices: NoticeContainer,
    pub realtime: RealtimeReportSummary,
}

pub fn validate(rt: RtFeed, schedule: Option<ValidationOutcome>, max_age: u64) -> RtOutcome {
    validate_with_previous(rt, None, schedule, max_age)
}

/// Validate the current snapshot. The optional previous snapshot is from the
/// same feed, in capture order, regardless of its header timestamp.
pub fn validate_with_previous(
    rt: RtFeed,
    previous: Option<&RtFeed>,
    schedule: Option<ValidationOutcome>,
    max_age: u64,
) -> RtOutcome {
    let (schedule_status, feed, mut notices) = prepare_schedule(schedule);
    rules::check(&rt, max_age, &mut notices);
    if let Some(previous) = previous {
        rules::check_sequence(previous, &rt, &mut notices);
    }
    let mut realtime = realtime_summary(&rt, schedule_status, max_age);
    realtime.previous_source = previous.map(|feed| feed.source.clone());
    realtime.previous_timestamp = previous.and_then(|feed| feed.message.header.timestamp);
    if let Some(feed) = &feed {
        realtime.detours = cross::check(&cross::Schedule::new(feed), &rt, None, &mut notices);
    }
    RtOutcome {
        schedule: feed,
        notices,
        realtime,
    }
}

/// Validate the three snapshots from one observation against one schedule.
/// The alert snapshot also provides detour context for Vehicle Positions.
pub fn validate_synchronized(
    trip_updates: RtFeed,
    vehicle_positions: RtFeed,
    service_alerts: RtFeed,
    schedule: Option<ValidationOutcome>,
    max_age: u64,
) -> RtOutcome {
    let (schedule_status, feed, mut notices) = prepare_schedule(schedule);
    let mut realtime = realtime_summary(&trip_updates, schedule_status, max_age);
    let schedule = feed.as_ref().map(cross::Schedule::new);
    for (role, snapshot, alerts) in [
        (RealtimeStreamRole::TripUpdates, &trip_updates, None),
        (
            RealtimeStreamRole::VehiclePositions,
            &vehicle_positions,
            Some(&service_alerts.message),
        ),
        (RealtimeStreamRole::ServiceAlerts, &service_alerts, None),
    ] {
        realtime.streams.push(RealtimeStreamSummary {
            role,
            source: snapshot.source.clone(),
            version: snapshot.message.header.gtfs_realtime_version.clone(),
            timestamp: snapshot.message.header.timestamp,
            entity_count: snapshot.message.entity.len(),
        });
        rules::check(snapshot, max_age, &mut notices);
        if let Some(schedule) = &schedule {
            realtime
                .detours
                .extend(cross::check(schedule, snapshot, alerts, &mut notices));
        }
    }
    realtime.entity_count = realtime
        .streams
        .iter()
        .map(|stream| stream.entity_count)
        .sum();
    realtime.vehicle_id_consistency = Some(vehicle_ids::check(
        &trip_updates,
        &vehicle_positions,
        &mut notices,
    ));
    RtOutcome {
        schedule: feed,
        notices,
        realtime,
    }
}

fn prepare_schedule(
    schedule: Option<ValidationOutcome>,
) -> (ScheduleStatus, Option<GtfsFeed>, NoticeContainer) {
    match schedule {
        Some(outcome) => (
            match outcome.feed.as_ref() {
                Some(feed) if cross::has_unusable_tables(feed) => ScheduleStatus::Partial,
                Some(_) => ScheduleStatus::Checked,
                None => ScheduleStatus::Unreadable,
            },
            outcome.feed,
            outcome.notices,
        ),
        None => (ScheduleStatus::NotProvided, None, NoticeContainer::new()),
    }
}

fn realtime_summary(
    rt: &RtFeed,
    schedule_status: ScheduleStatus,
    max_age: u64,
) -> RealtimeReportSummary {
    RealtimeReportSummary {
        source: rt.source.clone(),
        previous_source: None,
        previous_timestamp: None,
        fetched_at: rt.fetched_at.to_rfc3339(),
        version: rt.message.header.gtfs_realtime_version.clone(),
        timestamp: rt.message.header.timestamp,
        entity_count: rt.message.entity.len(),
        schedule_status,
        cross_checks_skipped: matches!(
            schedule_status,
            ScheduleStatus::NotProvided | ScheduleStatus::Unreadable
        )
        .then_some(CROSS_CHECK_COUNT),
        max_age_seconds: max_age,
        detours: Vec::new(),
        streams: Vec::new(),
        vehicle_id_consistency: None,
    }
}

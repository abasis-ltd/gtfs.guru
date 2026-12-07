use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Context;
use chrono::{DateTime, Utc};
use clap::{ArgGroup, Args, Subcommand};
use gtfs_guru_core::{default_runner, set_validation_date, validate_input, GtfsInput};
use gtfs_guru_report::{
    write_html_report_with_source_records, HtmlReportContext, ReportSummary, ReportSummaryContext,
    SarifReport, ValidationReport,
};
use gtfs_guru_rt::{RecordInspector, RtFeed, DEFAULT_MAX_AGE};
use reqwest::blocking::Client;

use crate::{exit_if_threshold_reached, FailOn};

#[derive(Debug, Args)]
#[command(subcommand_negates_reqs = true, args_conflicts_with_subcommands = true)]
#[command(group(ArgGroup::new("realtime_input").args(["rt", "rt_url", "trip_updates"]).required(true)))]
#[command(group(ArgGroup::new("schedule_input").args(["input", "no_static"]).required(true)))]
pub(crate) struct RtArgs {
    #[command(subcommand)]
    command: Option<RtCommand>,

    /// Local GTFS-Realtime protobuf file.
    #[arg(long, value_name = "FILE")]
    rt: Option<PathBuf>,

    /// Earlier local snapshot of the same feed, in capture order (E017 and E018).
    #[arg(long, conflicts_with = "trip_updates", value_name = "FILE")]
    previous_rt: Option<PathBuf>,

    /// HTTP(S) URL of a GTFS-Realtime protobuf message.
    #[arg(long, value_name = "URL")]
    rt_url: Option<reqwest::Url>,

    /// Companion Service Alerts protobuf for the same capture, used for detour checks.
    #[arg(
        long,
        requires = "input",
        conflicts_with = "trip_updates",
        value_name = "FILE"
    )]
    rt_alerts: Option<PathBuf>,

    /// Trip Updates protobuf in a synchronized three-stream capture.
    #[arg(long, requires_all = ["vehicle_positions", "service_alerts"], value_name = "FILE")]
    trip_updates: Option<PathBuf>,

    /// Vehicle Positions protobuf from the same capture as --trip-updates.
    #[arg(long, requires = "trip_updates", value_name = "FILE")]
    vehicle_positions: Option<PathBuf>,

    /// Service Alerts protobuf from the same capture as --trip-updates.
    #[arg(long, requires = "trip_updates", value_name = "FILE")]
    service_alerts: Option<PathBuf>,

    /// GTFS Schedule ZIP or unpacked directory.
    #[arg(short, long, value_name = "PATH")]
    input: Option<PathBuf>,

    /// Run realtime checks only.
    #[arg(long)]
    no_static: bool,

    /// Maximum header age in seconds before emitting a warning.
    #[arg(long, default_value_t = DEFAULT_MAX_AGE)]
    rt_max_age: u64,

    /// RFC3339 capture time shared by local snapshots, used for timestamp checks.
    #[arg(long, conflicts_with = "rt_url", value_name = "RFC3339")]
    rt_at: Option<DateTime<Utc>>,

    /// Write report.json, report.html, and system_errors.json to this directory.
    #[arg(
        short = 'o',
        long = "output_base",
        visible_alias = "output-base",
        required_unless_present = "stdout"
    )]
    output: Option<PathBuf>,

    /// Write only the combined JSON report to stdout.
    #[arg(long, conflicts_with = "output")]
    stdout: bool,

    /// Indent JSON.
    #[arg(long)]
    pretty: bool,

    /// Write SARIF findings to this path (relative to the output directory, if supplied).
    #[arg(long, value_name = "PATH")]
    sarif: Option<PathBuf>,

    /// Exit 2 when the combined report reaches this severity.
    #[arg(long, value_enum, default_value_t = FailOn::None)]
    fail_on: FailOn,
}

#[derive(Debug, Subcommand)]
enum RtCommand {
    /// Print a protobuf field or record from a local snapshot as JSON.
    Inspect {
        /// Local GTFS-Realtime protobuf file used to produce the report.
        #[arg(long, value_name = "FILE")]
        rt: PathBuf,

        /// Protobuf path such as entity[0].trip_update.trip.trip_id.
        #[arg(long, value_name = "PROTO_PATH")]
        path: String,
    },
}

pub(crate) fn run(args: &RtArgs) -> anyhow::Result<()> {
    if let Some(RtCommand::Inspect { rt, path }) = &args.command {
        let file = File::open(rt).with_context(|| format!("open {}", rt.display()))?;
        let value = gtfs_guru_rt::inspect(file, path)
            .with_context(|| format!("inspect `{path}` in {}", rt.display()))?;
        println!("{value}");
        return Ok(());
    }
    // Keep progress logs out of the stdout JSON stream.
    if args.stdout {
        gtfs_guru_core::set_performance_logs_enabled(false);
    }
    let started = Instant::now();
    let at = args.rt_at.unwrap_or_else(Utc::now);
    let include_records = args.output.is_some();
    let mut inspectors = Vec::new();
    let mut rt = if let Some(path) = args.rt.as_ref().or(args.trip_updates.as_ref()) {
        read_local(path, at, include_records, &mut inspectors)?
    } else {
        let url = args
            .rt_url
            .as_ref()
            .expect("clap requires --rt or --rt-url");
        anyhow::ensure!(
            matches!(url.scheme(), "http" | "https"),
            "--rt-url must use HTTP or HTTPS"
        );
        let response = Client::builder()
            .timeout(Duration::from_secs(90))
            .build()?
            .get(url.clone())
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .context("download GTFS-Realtime snapshot")?;
        let source = url.to_string();
        let (rt, inspector) =
            RtFeed::read_for_report(response, source.clone(), Utc::now(), include_records)?;
        inspectors.extend(inspector.map(|inspector| (source, inspector)));
        rt
    };
    if let Some(path) = &args.rt_alerts {
        let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
        let alerts = RtFeed::from_reader(file, path.display().to_string(), at)
            .with_context(|| format!("read companion Service Alerts {}", path.display()))?;
        rt = rt.with_service_alerts(alerts);
    }
    let companions = args
        .vehicle_positions
        .as_ref()
        .zip(args.service_alerts.as_ref())
        .map(|(positions, alerts)| -> anyhow::Result<_> {
            let positions = read_local(positions, at, include_records, &mut inspectors)?;
            let alerts = read_local(alerts, at, include_records, &mut inspectors)?;
            Ok((positions, alerts))
        })
        .transpose()?;

    let previous = args
        .previous_rt
        .as_ref()
        .map(|path| {
            let file = File::open(path)
                .with_context(|| format!("open previous snapshot {}", path.display()))?;
            RtFeed::from_reader(file, path.display().to_string(), at)
                .with_context(|| format!("decode previous snapshot {}", path.display()))
        })
        .transpose()?;
    let _date = args
        .rt_at
        .map(|at| set_validation_date(Some(at.date_naive())));
    let input = args.input.as_ref().map(GtfsInput::from_path).transpose()?;
    let schedule = input
        .as_ref()
        .map(|input| validate_input(input, &default_runner()));
    let system_errors = schedule
        .as_ref()
        .filter(|schedule| schedule.feed.is_none())
        .map(|schedule| ValidationReport::from_container(&schedule.notices))
        .unwrap_or_else(ValidationReport::empty);
    let outcome = match companions {
        Some((positions, alerts)) => {
            gtfs_guru_rt::validate_synchronized(rt, positions, alerts, schedule, args.rt_max_age)
        }
        None => {
            gtfs_guru_rt::validate_with_previous(rt, previous.as_ref(), schedule, args.rt_max_age)
        }
    };
    let mut context = ReportSummaryContext::new()
        .with_validator_version(env!("CARGO_PKG_VERSION"))
        .with_validation_time_seconds(started.elapsed().as_secs_f64());
    if let Some(input) = &input {
        context = context.with_gtfs_input(input.path());
        if let Ok(files) = input.reader().list_files() {
            context = context.with_files(files);
        }
    }
    if let Some(feed) = &outcome.schedule {
        context = context.with_feed(feed);
    }
    if let Some(output) = &args.output {
        context = context.with_output_directory(output);
    }
    if let Some(at) = args.rt_at {
        context = context.with_date_for_validation(at.date_naive().to_string());
    }
    let mut summary = ReportSummary::from_context(context);
    let source = input
        .as_ref()
        .map(|input| input.path().display().to_string())
        .unwrap_or_else(|| outcome.realtime.source.clone());
    summary.realtime = Some(outcome.realtime);
    let notices = outcome.notices;

    if let Some(output) = &args.output {
        fs::create_dir_all(output)
            .with_context(|| format!("create output directory {}", output.display()))?;
        let html_context = HtmlReportContext::from_summary(&summary, source);
        write_html_report_with_source_records(
            output.join("report.html"),
            &notices,
            &summary,
            html_context,
            Some(&|source, path| {
                inspectors
                    .iter()
                    .find(|(name, _)| name == source)?
                    .1
                    .record(path)
            }),
        )?;
        ValidationReport::from_container_with_summary(&notices, summary)
            .write_json_with_format(output.join("report.json"), args.pretty)?;
        system_errors.write_json_with_format(output.join("system_errors.json"), args.pretty)?;
    } else {
        let report = ValidationReport::from_container_with_summary(&notices, summary);
        let json = if args.pretty {
            serde_json::to_string_pretty(&report)?
        } else {
            serde_json::to_string(&report)?
        };
        println!("{json}");
    }
    if let Some(path) = &args.sarif {
        let path = args
            .output
            .as_ref()
            .map_or_else(|| path.clone(), |output| output.join(path));
        SarifReport::from_notices(&notices).write(&path)?;
    }
    exit_if_threshold_reached(args.fail_on, &notices);
    Ok(())
}

fn read_local(
    path: &Path,
    at: DateTime<Utc>,
    include_records: bool,
    inspectors: &mut Vec<(String, RecordInspector)>,
) -> anyhow::Result<RtFeed> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let source = path.display().to_string();
    let (rt, inspector) = RtFeed::read_for_report(file, source.clone(), at, include_records)
        .with_context(|| format!("read snapshot {}", path.display()))?;
    inspectors.extend(inspector.map(|inspector| (source, inspector)));
    Ok(rt)
}

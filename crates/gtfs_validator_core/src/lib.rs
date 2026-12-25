#![allow(clippy::too_many_arguments)]
#![allow(clippy::useless_vec)]
#![allow(clippy::items_after_test_module)]
#![allow(clippy::bool_assert_comparison)]
#![allow(clippy::needless_lifetimes)]
#![allow(clippy::unnecessary_lazy_evaluations)]
#![allow(clippy::unnecessary_map_or)]
#![allow(clippy::manual_map)]
#![allow(clippy::unnecessary_get_then_check)]
#![allow(clippy::derivable_impls)]
#![allow(clippy::manual_clamp)]
#![allow(clippy::type_complexity)]
#![allow(clippy::option_as_ref_deref)]
#![allow(clippy::needless_return)]
#![allow(clippy::result_large_err)]
#![allow(clippy::manual_pattern_char_comparison)]
#![allow(clippy::unnecessary_cast)]
#![allow(clippy::manual_range_patterns)]
#![allow(clippy::bind_instead_of_map)]
#![allow(clippy::field_reassign_with_default)]
// The validation engine shares borrowed feed data across rayon workers. Auto
// traits already prove those types thread-safe; a hand-written `unsafe impl`
// would silently keep compiling if a field later became non-Send.
#![forbid(unsafe_code)]

#[cfg(feature = "parallel")]
mod csv_blocks;
pub mod csv_reader;
pub mod csv_scan;
mod csv_schema;
#[cfg(feature = "parallel")]
mod csv_typed;
pub mod csv_univocity;
mod csv_validation;
pub mod diff;
pub mod engine;
mod farm_hash;
pub mod feed;
pub mod fix;
mod fix_suggest;
pub mod geojson;
mod id_set;
#[cfg(feature = "parallel")]
mod inflate;
pub mod input;
mod java_order;
mod keyed_table;
pub mod notice;
pub mod notice_schema;
mod packed_table;
mod parallel;
pub mod progress;
mod ring;
pub mod rules;
/// Shared with the report crate; not part of the public interface.
#[doc(hidden)]
pub mod service_days;
pub mod shape_lines;
mod shared_file;
pub mod spdx_licenses;
pub mod spec_baseline;
pub mod spec_changes;
pub mod spec_surface;
pub mod string_pool;
mod table_status;
pub mod timing;
pub mod trip_patterns;
mod validation_context;
pub mod validator;

pub use csv_reader::{read_csv_from_reader, CsvParseError, CsvTable};
pub use diff::{diff_feeds, FeedDiff};
pub use engine::{
    validate_bytes, validate_bytes_reader, validate_bytes_reader_and_progress,
    validate_bytes_reader_and_progress_and_timing, validate_bytes_reader_with_timing,
    validate_input, validate_input_and_progress, ValidationOutcome,
};
pub use feed::GtfsFeed;
pub use fix::{
    apply_fixes, ConflictReason, FixConflict, FixCounts, FixError, FixOutcome, FixPlan, PlannedEdit,
};
pub use input::{
    collect_input_notices, GtfsBytesReader, GtfsInput, GtfsInputError, GtfsInputReader,
    GtfsInputSource,
};
pub use keyed_table::{KeyedRow, KeyedTable};
pub use notice::{
    Fix, FixOperation, FixSafety, NoticeContainer, NoticeGeometry, NoticeGeometryPoint,
    NoticeSeverity, ValidationNotice,
};
pub use notice_schema::build_notice_schema_map;
pub use packed_table::{PackedRows, PackedTable};
pub use progress::{NoOpProgressHandler, ProgressHandler};
pub use rules::default_runner;
pub use spec_baseline::{
    canonical_baseline_id, spec_baseline, spec_revision_id, Acknowledged, SpecBaseline,
};
pub use spec_changes::{spec_changes, validate_spec_changes, SpecChanges, SupportStatus};
pub use spec_surface::{spec_surface, SpecSurface};
pub use string_pool::StringPool;
pub use table_status::TableStatus;
pub use timing::{TimingCategory, TimingCollector, TimingRecord, TimingSummary};
pub use validation_context::{
    cancellation_token, google_rules_enabled, is_cancelled, notice_group_limit,
    performance_logs_enabled, set_cancellation_token, set_google_rules_enabled,
    set_notice_group_limit, set_performance_logs_enabled, set_thorough_mode_enabled,
    set_validation_country_code, set_validation_date, thorough_mode_enabled,
    validation_country_code, validation_date, CancellationGuard, CancellationToken,
    NoticeGroupLimitGuard, ThoroughModeGuard, ValidationContextState, ValidationCountryCodeGuard,
    ValidationDateGuard, ValidationGoogleRulesGuard,
};
pub use validator::{Validator, ValidatorRunner};

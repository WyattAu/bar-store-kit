//! Versioned, validated storage for time series: OHLCV bars and trade
//! ticks inside the estate.data envelope.
//!
//! One series lives in one file, append-only JSONL: every line is an
//! estate.data v1 envelope record
//! (`fmt`/`ver`/`kind`/`updated_at`/`data`) whose `kind` is
//! `bar-store.<symbol>.<interval>` and whose `data` carries the symbol,
//! interval, provenance (`source`, `fetched_at_ms`) and rows. Legacy
//! bare-row tapes (`{"t":..,"o":..}`, `{"px":..,"sz":..}`) read through
//! the same reader via serde aliases; a file is either enveloped or
//! legacy, never mixed.
//!
//! The contract is strict on purpose: every row is validated (finite
//! values, `ts_ms >= 0`, `high >= max(open, close)`,
//! `low <= min(open, close)`, `volume >= 0`, `size >= 0`), timestamps are
//! strictly increasing across the whole file, and a newer envelope
//! version is refused loudly instead of being misread.
//!
//! ```
//! use bar_store_kit::{append_with, read_bars, Bar, Interval, Provenance, Row, SeriesSpec};
//!
//! let dir = std::env::temp_dir().join("bar-store-doc-example");
//! std::fs::create_dir_all(&dir).unwrap();
//! let path = dir.join("BTC.1h.jsonl");
//! let _ = std::fs::remove_file(&path);
//!
//! let spec = SeriesSpec::new("BTC", Interval::H1).unwrap();
//! let provenance = Provenance::new("hyperliquid", 1_700_000_000_000).unwrap();
//! let rows = [Row::Bar(Bar::new(1_700_000_000_000, 1.0, 2.0, 0.5, 1.5, 10.0).unwrap())];
//! append_with(&path, &spec, &provenance, &rows, "2026-12-12T00:00:00Z").unwrap();
//!
//! let bars = read_bars(&path).unwrap();
//! assert_eq!(bars.len(), 1);
//! ```

#![forbid(unsafe_code)]

mod bar;
mod envelope;
mod error;
mod hash;
mod interval;
mod quality;
mod snapshot;
mod store;
mod tick;
mod time;

pub use bar::Bar;
pub use envelope::{
    check_next, Provenance, Record, Row, SeriesEnvelope, SeriesSpec, FMT, KIND_PREFIX, VER,
};
pub use error::{Error, RowError};
pub use interval::Interval;
pub use quality::{
    check_path, check_reader, parse_duration_ms, system_now_ms, DuplicateFindings, Example,
    Findings, Gap, GapFindings, MonotonicFindings, OutlierFindings, ParseFindings, QualityConfig,
    QualityReport, ReportConfig, ReportRecord, SchemaFindings, StalenessFindings, Verdict,
    REPORT_KIND,
};
pub use snapshot::{
    load, snapshot, snapshot_at, verify, FileEntry, Manifest, Mutation, SnapshotData,
    SnapshotReader, Verified, HASH_HEX, MAX_DEPTH, SNAPSHOT_KIND,
};
pub use store::{append, append_with, read_bars, read_series, read_ticks, Series};
pub use tick::{Side, Tick};
pub use time::{civil_from_days, days_from_civil, now_rfc3339, rfc3339_from_unix_ms};

#[cfg(kani)]
mod verify;

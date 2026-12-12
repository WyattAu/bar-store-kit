//! Error types: row validation ([`RowError`]) and store/envelope failures
//! ([`Error`]).
//!
//! Every refusal is typed and carries the offending value; nothing in
//! this crate panics on hostile data.

use core::fmt;

use crate::interval::Interval;
use crate::snapshot::Mutation;

/// A single row (bar or tick) failed the strict value contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowError {
    /// A price, volume, or size field was NaN or infinite.
    NonFinite {
        /// The offending field name.
        field: &'static str,
    },
    /// The timestamp was negative (the documented domain is `ts_ms >= 0`).
    NegativeTimestamp,
    /// Volume was negative.
    NegativeVolume,
    /// Tick price was negative.
    NegativePrice,
    /// Tick size was negative.
    NegativeSize,
    /// `high < max(open, close)`.
    HighBelowBody,
    /// `low > min(open, close)`.
    LowAboveBody,
}

impl fmt::Display for RowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFinite { field } => write!(f, "{field} is not finite"),
            Self::NegativeTimestamp => write!(f, "ts_ms is negative"),
            Self::NegativeVolume => write!(f, "volume is negative"),
            Self::NegativePrice => write!(f, "price is negative"),
            Self::NegativeSize => write!(f, "size is negative"),
            Self::HighBelowBody => write!(f, "high < max(open, close)"),
            Self::LowAboveBody => write!(f, "low > min(open, close)"),
        }
    }
}

impl std::error::Error for RowError {}

/// A store or envelope operation failed.
#[derive(Debug)]
pub enum Error {
    /// Underlying file operation failed.
    Io(std::io::Error),
    /// A line was not valid JSON, or did not match the expected shape.
    Json {
        /// 1-based line number.
        line: usize,
        /// The serde error.
        source: serde_json::Error,
    },
    /// A row failed the value contract.
    InvalidRow {
        /// 1-based line number.
        line: usize,
        /// The row error.
        source: RowError,
    },
    /// Timestamps went backwards.
    NotMonotonic {
        /// The last accepted timestamp.
        previous: i64,
        /// The offending timestamp.
        found: i64,
    },
    /// Two rows shared a timestamp (strictly increasing is the contract).
    DuplicateTimestamp {
        /// The repeated timestamp.
        ts_ms: i64,
    },
    /// The envelope `fmt` field was present but not `estate.data`.
    EnvelopeFormat {
        /// 1-based line number.
        line: usize,
        /// The value found.
        found: String,
    },
    /// The envelope version was zero or otherwise unusable.
    InvalidVersion {
        /// 1-based line number.
        line: usize,
        /// The version found.
        ver: u32,
    },
    /// The envelope version is newer than this reader knows. Refused
    /// loudly: a newer writer may have a payload shape this reader would
    /// silently misinterpret.
    VersionTooNew {
        /// 1-based line number.
        line: usize,
        /// The version found.
        ver: u32,
        /// The newest version this reader knows.
        known: u32,
    },
    /// The envelope `kind` did not match the series or the other records.
    KindMismatch {
        /// 1-based line number (0 when the check is not line-local).
        line: usize,
        /// The expected kind.
        expected: String,
        /// The kind found.
        found: String,
    },
    /// Enveloped and legacy bare lines appeared in the same file.
    MixedFormats {
        /// 1-based line number of the first line in the other shape.
        line: usize,
    },
    /// A row's type did not match the series interval.
    RowTypeMismatch {
        /// 1-based line number.
        line: usize,
        /// The declared interval.
        interval: Interval,
    },
    /// A record or append carried no rows.
    EmptyBatch,
    /// The symbol was empty.
    EmptySymbol,
    /// The symbol contained `.`, the kind separator.
    SymbolContainsSeparator,
    /// The symbol contained a control character.
    InvalidSymbolChar,
    /// The provenance source was empty.
    EmptySource,
    /// The provenance fetch time was negative.
    NegativeFetchTime,
    /// The envelope `updated_at` was empty.
    EmptyUpdatedAt,
    /// The interval string was not one of the known intervals.
    UnknownInterval(String),
    /// `read_bars` was asked to read a tick series.
    NotBars,
    /// `read_ticks` was asked to read a bar series.
    NotTicks,
    /// A legacy file mixed bar and tick rows.
    MixedRowTypes {
        /// 1-based line number.
        line: usize,
    },
    /// The system clock was before the Unix epoch.
    Clock,
    /// A snapshot file disagreed with its manifest, or the manifest
    /// itself is unusable.
    Snapshot {
        /// Relative path of the first offender (empty when not
        /// path-local).
        path: String,
        /// What was wrong.
        class: Mutation,
        /// The manifest's value (hash or size), when the file is listed.
        expected: Option<String>,
        /// The recomputed value, when the file exists.
        found: Option<String>,
    },
    /// The manifest bytes were not a valid snapshot manifest document.
    ManifestParse {
        /// The serde error.
        source: serde_json::Error,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io: {e}"),
            Self::Json { line, source } => write!(f, "line {line}: invalid JSON: {source}"),
            Self::InvalidRow { line, source } => write!(f, "line {line}: invalid row: {source}"),
            Self::NotMonotonic { previous, found } => {
                write!(f, "timestamps not increasing: {found} after {previous}")
            }
            Self::DuplicateTimestamp { ts_ms } => {
                write!(f, "duplicate timestamp {ts_ms} (strictly increasing is required)")
            }
            Self::EnvelopeFormat { line, found } => {
                write!(f, "line {line}: fmt is {found:?}, expected \"estate.data\"")
            }
            Self::InvalidVersion { line, ver } => {
                write!(f, "line {line}: envelope ver {ver} is not usable")
            }
            Self::VersionTooNew { line, ver, known } => write!(
                f,
                "line {line}: LOUD: envelope ver {ver} is newer than known {known} - upgrade this reader"
            ),
            Self::KindMismatch {
                line,
                expected,
                found,
            } => write!(f, "line {line}: kind {found:?} != expected {expected:?}"),
            Self::MixedFormats { line } => {
                write!(f, "line {line}: envelope and legacy rows mixed in one file")
            }
            Self::RowTypeMismatch { line, interval } => {
                write!(f, "line {line}: row type does not match interval {interval}")
            }
            Self::EmptyBatch => write!(f, "no rows"),
            Self::EmptySymbol => write!(f, "symbol is empty"),
            Self::SymbolContainsSeparator => {
                write!(f, "symbol contains '.' (reserved as the kind separator)")
            }
            Self::InvalidSymbolChar => write!(f, "symbol contains a control character"),
            Self::EmptySource => write!(f, "provenance source is empty"),
            Self::NegativeFetchTime => write!(f, "provenance fetched_at_ms is negative"),
            Self::EmptyUpdatedAt => write!(f, "updated_at is empty"),
            Self::UnknownInterval(s) => write!(f, "unknown interval {s:?}"),
            Self::NotBars => write!(f, "series contains tick rows; read_ticks expected"),
            Self::NotTicks => write!(f, "series contains bar rows; read_bars expected"),
            Self::MixedRowTypes { line } => {
                write!(f, "line {line}: bar and tick rows mixed in one legacy file")
            }
            Self::Clock => write!(f, "system clock is before the Unix epoch"),
            Self::Snapshot {
                path,
                class,
                expected,
                found,
            } => {
                write!(f, "snapshot: {class}")?;
                if !path.is_empty() {
                    write!(f, " at {path:?}")?;
                }
                if let Some(expected) = expected {
                    write!(f, " (manifest {expected})")?;
                }
                if let Some(found) = found {
                    write!(f, " (found {found})")?;
                }
                Ok(())
            }
            Self::ManifestParse { source } => {
                write!(f, "manifest: not a snapshot manifest: {source}")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Json { source, .. } | Self::ManifestParse { source } => Some(source),
            Self::InvalidRow { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

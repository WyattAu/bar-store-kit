//! The estate.data envelope payload and record types.
//!
//! One record is one JSONL line:
//!
//! ```json
//! {"fmt":"estate.data","ver":1,"kind":"bar-store.BTC.1h",
//!  "updated_at":"2026-12-12T00:00:00Z",
//!  "data":{"symbol":"BTC","interval":"1h",
//!          "provenance":{"source":"hyperliquid","fetched_at_ms":1794459600000},
//!          "rows":[{"ts_ms":1794459600000,"open":1.0,"high":2.0,
//!                   "low":0.5,"close":1.5,"volume":10.0}]}}
//! ```
//!
//! The envelope fields are the estate.data v1 fields (`fmt`, `ver`,
//! `kind`, `updated_at`, `data`); `kind` is
//! `bar-store.<symbol>.<interval>`.

use serde::{Deserialize, Serialize};

use crate::bar::Bar;
use crate::error::{Error, RowError};
use crate::interval::Interval;
use crate::tick::Tick;

/// The envelope format marker.
pub const FMT: &str = "estate.data";
/// The envelope version this reader knows.
pub const VER: u32 = 1;
/// The kind prefix for this crate.
pub const KIND_PREFIX: &str = "bar-store";

/// Where a batch came from and when it was fetched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    /// Producer or venue name (e.g. `hyperliquid`, `binance`).
    pub source: String,
    /// Fetch time, milliseconds since the Unix epoch.
    pub fetched_at_ms: i64,
}

impl Provenance {
    /// Construct and validate provenance.
    ///
    /// # Errors
    ///
    /// [`Error::EmptySource`] or [`Error::NegativeFetchTime`].
    pub fn new(source: impl Into<String>, fetched_at_ms: i64) -> Result<Self, Error> {
        let p = Self {
            source: source.into(),
            fetched_at_ms,
        };
        if p.source.is_empty() {
            return Err(Error::EmptySource);
        }
        if p.fetched_at_ms < 0 {
            return Err(Error::NegativeFetchTime);
        }
        Ok(p)
    }
}

/// One row of a series: a bar or a tick.
///
/// Serialized untagged: a bar object carries `ts_ms/open/high/low/close/
/// volume`, a tick object carries `ts_ms/price/size/side`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Row {
    /// An OHLCV bar.
    Bar(Bar),
    /// A trade tick.
    Tick(Tick),
}

impl Row {
    /// The row timestamp.
    #[must_use]
    pub const fn ts_ms(self) -> i64 {
        match self {
            Self::Bar(b) => b.ts_ms,
            Self::Tick(t) => t.ts_ms,
        }
    }

    /// Validate the row's value contract.
    ///
    /// # Errors
    ///
    /// The first violated rule as a [`RowError`].
    pub fn validate(self) -> Result<(), RowError> {
        match self {
            Self::Bar(b) => b.validate(),
            Self::Tick(t) => t.validate(),
        }
    }

    /// True when the row type matches the interval (ticks for `Tick`,
    /// bars for every bar interval).
    #[must_use]
    pub const fn matches(self, interval: Interval) -> bool {
        match self {
            Self::Bar(_) => !interval.is_tick(),
            Self::Tick(_) => interval.is_tick(),
        }
    }
}

/// The `data` payload of one envelope record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeriesEnvelope {
    /// Instrument symbol (no `.`; the kind separator).
    pub symbol: String,
    /// Sampling interval.
    pub interval: Interval,
    /// Where this batch came from.
    pub provenance: Provenance,
    /// The rows of this batch.
    pub rows: Vec<Row>,
}

/// One envelope record (one JSONL line).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// Always [`FMT`].
    #[serde(rename = "fmt")]
    pub fmt: String,
    /// Envelope version; this reader knows [`VER`].
    pub ver: u32,
    /// `bar-store.<symbol>.<interval>`.
    pub kind: String,
    /// RFC 3339 UTC write time.
    pub updated_at: String,
    /// The payload.
    pub data: SeriesEnvelope,
}

/// The identity of a series: symbol + interval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesSpec {
    /// Instrument symbol.
    pub symbol: String,
    /// Sampling interval.
    pub interval: Interval,
}

impl SeriesSpec {
    /// Construct a spec, validating the symbol.
    ///
    /// # Errors
    ///
    /// [`Error::EmptySymbol`], [`Error::SymbolContainsSeparator`], or
    /// [`Error::InvalidSymbolChar`].
    pub fn new(symbol: impl Into<String>, interval: Interval) -> Result<Self, Error> {
        let symbol = symbol.into();
        validate_symbol(&symbol)?;
        Ok(Self { symbol, interval })
    }

    /// The envelope kind for this series.
    #[must_use]
    pub fn kind(&self) -> String {
        format!("{KIND_PREFIX}.{}.{}", self.symbol, self.interval)
    }
}

/// Symbols are kind components: non-empty, no `.` (the separator), no
/// control characters.
fn validate_symbol(symbol: &str) -> Result<(), Error> {
    if symbol.is_empty() {
        return Err(Error::EmptySymbol);
    }
    if symbol.contains('.') {
        return Err(Error::SymbolContainsSeparator);
    }
    if symbol.chars().any(char::is_control) {
        return Err(Error::InvalidSymbolChar);
    }
    Ok(())
}

/// Enforce the strictly-increasing timestamp contract between two rows.
///
/// This is the one ordering rule of the format: equal timestamps are
/// duplicates, smaller timestamps are non-monotonic, both refused.
///
/// # Errors
///
/// [`Error::DuplicateTimestamp`] when `ts == previous`,
/// [`Error::NotMonotonic`] when `ts < previous`.
pub fn check_next(previous: Option<i64>, ts: i64) -> Result<(), Error> {
    if let Some(prev) = previous {
        if ts == prev {
            return Err(Error::DuplicateTimestamp { ts_ms: ts });
        }
        if ts < prev {
            return Err(Error::NotMonotonic {
                previous: prev,
                found: ts,
            });
        }
    }
    Ok(())
}

impl Record {
    /// Build a record for a batch, validating everything.
    ///
    /// # Errors
    ///
    /// Any envelope, row, or ordering violation.
    pub fn new(
        spec: &SeriesSpec,
        provenance: &Provenance,
        rows: Vec<Row>,
        updated_at: &str,
    ) -> Result<Self, Error> {
        let record = Self {
            fmt: FMT.to_owned(),
            ver: VER,
            kind: spec.kind(),
            updated_at: updated_at.to_owned(),
            data: SeriesEnvelope {
                symbol: spec.symbol.clone(),
                interval: spec.interval,
                provenance: provenance.clone(),
                rows,
            },
        };
        record.validate(0)?;
        Ok(record)
    }

    /// Validate the envelope fields, the payload, and the batch ordering.
    ///
    /// # Errors
    ///
    /// The first violated rule.
    pub fn validate(&self, line: usize) -> Result<(), Error> {
        if self.fmt != FMT {
            return Err(Error::EnvelopeFormat {
                line,
                found: self.fmt.clone(),
            });
        }
        if self.ver == 0 {
            return Err(Error::InvalidVersion {
                line,
                ver: self.ver,
            });
        }
        if self.ver > VER {
            return Err(Error::VersionTooNew {
                line,
                ver: self.ver,
                known: VER,
            });
        }
        if self.updated_at.is_empty() {
            return Err(Error::EmptyUpdatedAt);
        }
        validate_symbol(&self.data.symbol)?;
        Self::validate_provenance(&self.data.provenance)?;
        let expected = SeriesSpec {
            symbol: self.data.symbol.clone(),
            interval: self.data.interval,
        }
        .kind();
        if self.kind != expected {
            return Err(Error::KindMismatch {
                line,
                expected,
                found: self.kind.clone(),
            });
        }
        self.validate_rows(line)
    }

    /// Validate only the rows (values, type-vs-interval, ordering).
    ///
    /// # Errors
    ///
    /// The first violated rule.
    pub fn validate_rows(&self, line: usize) -> Result<(), Error> {
        if self.data.rows.is_empty() {
            return Err(Error::EmptyBatch);
        }
        let mut previous = None;
        for row in &self.data.rows {
            row.validate()
                .map_err(|source| Error::InvalidRow { line, source })?;
            if !row.matches(self.data.interval) {
                return Err(Error::RowTypeMismatch {
                    line,
                    interval: self.data.interval,
                });
            }
            check_next(previous, row.ts_ms())?;
            previous = Some(row.ts_ms());
        }
        Ok(())
    }

    /// Validate provenance (shared with append).
    ///
    /// # Errors
    ///
    /// [`Error::EmptySource`] or [`Error::NegativeFetchTime`].
    pub fn validate_provenance(p: &Provenance) -> Result<(), Error> {
        if p.source.is_empty() {
            return Err(Error::EmptySource);
        }
        if p.fetched_at_ms < 0 {
            return Err(Error::NegativeFetchTime);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{check_next, Provenance, Record, Row, SeriesSpec};
    use crate::bar::Bar;
    use crate::error::Error;
    use crate::interval::Interval;

    fn bar(ts: i64) -> Row {
        Row::Bar(Bar::new(ts, 1.0, 2.0, 0.5, 1.5, 1.0).unwrap())
    }

    #[test]
    fn kind_is_symbol_dot_interval() {
        let spec = SeriesSpec::new("BTC", Interval::H1).unwrap();
        assert_eq!(spec.kind(), "bar-store.BTC.1h");
    }

    #[test]
    fn symbols_with_the_separator_are_refused() {
        assert!(matches!(
            SeriesSpec::new("BTC.USDT", Interval::H1),
            Err(Error::SymbolContainsSeparator)
        ));
        assert!(matches!(
            SeriesSpec::new("", Interval::H1),
            Err(Error::EmptySymbol)
        ));
    }

    #[test]
    fn record_roundtrips_and_rejects_version_two() {
        let spec = SeriesSpec::new("BTC", Interval::H1).unwrap();
        let prov = Provenance::new("hyperliquid", 1).unwrap();
        let rec = Record::new(&spec, &prov, vec![bar(0), bar(1)], "2026-12-12T00:00:00Z").unwrap();
        let line = serde_json::to_string(&rec).unwrap();
        let back: Record = serde_json::from_str(&line).unwrap();
        assert_eq!(back, rec);

        let mut newer = rec;
        newer.ver = 2;
        assert!(matches!(
            newer.validate(0),
            Err(Error::VersionTooNew { .. })
        ));
    }

    #[test]
    fn ordering_rule_is_strict() {
        assert!(check_next(None, 5).is_ok());
        assert!(check_next(Some(5), 6).is_ok());
        assert!(matches!(
            check_next(Some(5), 5),
            Err(Error::DuplicateTimestamp { ts_ms: 5 })
        ));
        assert!(matches!(
            check_next(Some(5), 4),
            Err(Error::NotMonotonic {
                previous: 5,
                found: 4
            })
        ));
    }
}

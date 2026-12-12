//! OHLCV bars with the strict value contract.
//!
//! A [`Bar`] is valid when:
//! - every price and the volume is finite,
//! - `ts_ms >= 0` (milliseconds since the Unix epoch; the documented
//!   range is `0..=i64::MAX`),
//! - `volume >= 0`,
//! - `high >= max(open, close)` and `low <= min(open, close)` (which
//!   implies `low <= high`).
//!
//! The fields are public for ergonomic construction from adapters; the
//! contract is enforced by [`Bar::new`] and [`Bar::validate`], and the
//! store re-validates every bar it reads or writes.

use serde::{Deserialize, Serialize};

use crate::error::RowError;

/// One OHLCV bar.
///
/// Deserialization accepts the fleet's legacy field names as aliases
/// (`t`, `o`, `h`, `l`, `c`, `v`) so existing bare JSONL tapes read
/// through the same type; serialization always emits the canonical
/// names.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    /// Bar timestamp, milliseconds since the Unix epoch.
    #[serde(alias = "t")]
    pub ts_ms: i64,
    /// First price of the interval.
    #[serde(alias = "o")]
    pub open: f64,
    /// Highest price of the interval.
    #[serde(alias = "h")]
    pub high: f64,
    /// Lowest price of the interval.
    #[serde(alias = "l")]
    pub low: f64,
    /// Last price of the interval.
    #[serde(alias = "c")]
    pub close: f64,
    /// Traded volume over the interval.
    #[serde(alias = "v")]
    pub volume: f64,
}

impl Bar {
    /// Construct a bar, validating the contract.
    ///
    /// # Errors
    ///
    /// Returns the first violated rule as a [`RowError`].
    pub fn new(
        ts_ms: i64,
        open: f64,
        high: f64,
        low: f64,
        close: f64,
        volume: f64,
    ) -> Result<Self, RowError> {
        let bar = Self {
            ts_ms,
            open,
            high,
            low,
            close,
            volume,
        };
        bar.validate()?;
        Ok(bar)
    }

    /// Validate the contract on an already-constructed bar.
    ///
    /// # Errors
    ///
    /// Returns the first violated rule as a [`RowError`].
    pub fn validate(&self) -> Result<(), RowError> {
        for (field, value) in [
            ("open", self.open),
            ("high", self.high),
            ("low", self.low),
            ("close", self.close),
            ("volume", self.volume),
        ] {
            if !value.is_finite() {
                return Err(RowError::NonFinite { field });
            }
        }
        if self.ts_ms < 0 {
            return Err(RowError::NegativeTimestamp);
        }
        if self.volume < 0.0 {
            return Err(RowError::NegativeVolume);
        }
        if self.high < self.open.max(self.close) {
            return Err(RowError::HighBelowBody);
        }
        if self.low > self.open.min(self.close) {
            return Err(RowError::LowAboveBody);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::Bar;
    use crate::error::RowError;

    #[test]
    fn valid_bar_roundtrips_through_serde() {
        let bar = Bar::new(1_700_000_000_000, 1.0, 2.0, 0.5, 1.5, 10.0).unwrap();
        let json = serde_json::to_string(&bar).unwrap();
        assert_eq!(
            json,
            r#"{"ts_ms":1700000000000,"open":1.0,"high":2.0,"low":0.5,"close":1.5,"volume":10.0}"#
        );
        let back: Bar = serde_json::from_str(&json).unwrap();
        assert_eq!(back, bar);
    }

    #[test]
    fn legacy_aliases_parse_extra_fields_are_ignored() {
        let bar: Bar = serde_json::from_str(
            r#"{"coin":"BTC","t":1000,"o":1.0,"h":2.0,"l":0.5,"c":1.5,"v":3.0,"n":42}"#,
        )
        .unwrap();
        assert_eq!(bar, Bar::new(1000, 1.0, 2.0, 0.5, 1.5, 3.0).unwrap());
    }

    #[test]
    fn rejects_each_rule_with_its_own_error() {
        let base = (0, 1.0, 2.0, 0.5, 1.5, 1.0);
        let cases = [
            (
                (0, f64::NAN, 2.0, 0.5, 1.5, 1.0),
                RowError::NonFinite { field: "open" },
            ),
            (
                (0, 1.0, f64::INFINITY, 0.5, 1.5, 1.0),
                RowError::NonFinite { field: "high" },
            ),
            (
                (0, 1.0, 2.0, f64::NEG_INFINITY, 1.5, 1.0),
                RowError::NonFinite { field: "low" },
            ),
            (
                (0, 1.0, 2.0, 0.5, f64::NAN, 1.0),
                RowError::NonFinite { field: "close" },
            ),
            (
                (0, 1.0, 2.0, 0.5, 1.5, f64::NAN),
                RowError::NonFinite { field: "volume" },
            ),
            ((-1, 1.0, 2.0, 0.5, 1.5, 1.0), RowError::NegativeTimestamp),
            ((0, 1.0, 2.0, 0.5, 1.5, -1.0), RowError::NegativeVolume),
            ((0, 1.0, 1.0, 0.5, 1.5, 1.0), RowError::HighBelowBody),
            ((0, 1.0, 2.0, 1.6, 1.5, 1.0), RowError::LowAboveBody),
        ];
        for (args, want) in cases {
            assert_eq!(
                Bar::new(args.0, args.1, args.2, args.3, args.4, args.5),
                Err(want)
            );
        }
        assert!(Bar::new(base.0, base.1, base.2, base.3, base.4, base.5).is_ok());
    }
}

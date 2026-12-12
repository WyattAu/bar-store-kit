//! Ticks (individual trades) with the strict value contract.
//!
//! A [`Tick`] is valid when every value is finite, `ts_ms >= 0`,
//! `price >= 0`, and `size >= 0`.

use serde::{Deserialize, Serialize};

use crate::error::RowError;

/// Aggressor side of a trade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    /// Buyer-initiated (lifted the ask).
    #[serde(rename = "buy", alias = "B")]
    Buy,
    /// Seller-initiated (hit the bid).
    #[serde(rename = "sell", alias = "A", alias = "S")]
    Sell,
}

impl Side {
    /// The canonical on-disk string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Buy => "buy",
            Self::Sell => "sell",
        }
    }
}

/// One trade tick.
///
/// Deserialization accepts the fleet's legacy field names (`t`/`time`,
/// `px`, `sz`) and side codes (`B`/`A`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tick {
    /// Trade timestamp, milliseconds since the Unix epoch.
    #[serde(alias = "t", alias = "time")]
    pub ts_ms: i64,
    /// Trade price.
    #[serde(alias = "px")]
    pub price: f64,
    /// Trade size.
    #[serde(alias = "sz")]
    pub size: f64,
    /// Aggressor side.
    pub side: Side,
}

impl Tick {
    /// Construct a tick, validating the contract.
    ///
    /// # Errors
    ///
    /// Returns the first violated rule as a [`RowError`].
    // `size` and `side` are the domain names; renaming either would hurt
    // the API more than the lint helps.
    #[allow(clippy::similar_names)]
    pub fn new(ts_ms: i64, price: f64, size: f64, side: Side) -> Result<Self, RowError> {
        let tick = Self {
            ts_ms,
            price,
            size,
            side,
        };
        tick.validate()?;
        Ok(tick)
    }

    /// Validate the contract on an already-constructed tick.
    ///
    /// # Errors
    ///
    /// Returns the first violated rule as a [`RowError`].
    pub fn validate(&self) -> Result<(), RowError> {
        for (field, value) in [("price", self.price), ("size", self.size)] {
            if !value.is_finite() {
                return Err(RowError::NonFinite { field });
            }
        }
        if self.ts_ms < 0 {
            return Err(RowError::NegativeTimestamp);
        }
        if self.price < 0.0 {
            return Err(RowError::NegativePrice);
        }
        if self.size < 0.0 {
            return Err(RowError::NegativeSize);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{Side, Tick};
    use crate::error::RowError;

    #[test]
    fn string_encoded_numeric_fields_are_refused() {
        // The Hyperliquid trade tape encodes px/sz as JSON strings; the
        // adapter must coerce them to numbers before the row reaches the
        // store (documented in README "Adoption").
        let r: Result<Tick, _> =
            serde_json::from_str(r#"{"px":"62030.0","side":"B","sz":"0.37","time":1}"#);
        assert!(r.is_err());
    }

    #[test]
    fn numeric_legacy_trade_fields_parse() {
        let tick: Tick =
            serde_json::from_str(r#"{"px":62030.0,"side":"A","sz":0.37,"time":1234}"#).unwrap();
        assert_eq!(tick, Tick::new(1234, 62030.0, 0.37, Side::Sell).unwrap());
        let json = serde_json::to_string(&tick).unwrap();
        assert_eq!(
            json,
            r#"{"ts_ms":1234,"price":62030.0,"size":0.37,"side":"sell"}"#
        );
    }

    #[test]
    fn rejects_each_rule_with_its_own_error() {
        let cases = [
            (
                (0, f64::NAN, 1.0, Side::Buy),
                RowError::NonFinite { field: "price" },
            ),
            (
                (0, 1.0, f64::INFINITY, Side::Buy),
                RowError::NonFinite { field: "size" },
            ),
            ((-1, 1.0, 1.0, Side::Buy), RowError::NegativeTimestamp),
            ((0, -1.0, 1.0, Side::Buy), RowError::NegativePrice),
            ((0, 1.0, -1.0, Side::Buy), RowError::NegativeSize),
        ];
        for (args, want) in cases {
            assert_eq!(Tick::new(args.0, args.1, args.2, args.3), Err(want));
        }
    }
}

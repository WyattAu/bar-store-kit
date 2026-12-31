//! The validated bridge between the estate's two OHLCV lanes.
//!
//! [`tape-kit`](https://crates.io/crates/tape-kit) stores prices as
//! `i64` at a fixed-point scale of 1e8 (the money-path lane, D-01);
//! [`bar-store-kit`](https://crates.io/crates/bar-store-kit) stores
//! `f64` bars inside the estate.data envelope (the measurement lane).
//! Both formats validate their rows in isolation; nothing owned the
//! conversion between them, which is where precision loss silently
//! breeds. This crate owns it.
//!
//! Two conversion policies, both explicit:
//!
//! - [`to_candle`] converts with **nearest-integer rounding** and
//!   refuses sub-scale prices (a price below [`PRICE_SCALE`]
//!   resolution is refused, never silently zeroed) and out-of-range
//!   magnitudes. Rounding error is bounded: `|scaled - px*1e8| <=
//!   0.5`. This is the practical lane-to-lane conversion.
//! - [`to_candle_exact`] additionally requires **canonicity**: the
//!   `f64` must be the nearest representable value of its money-lane
//!   integer (`k/1e8 == px`). Honest decimals pass; float dust
//!   (`0.1 + 0.2` artifacts, sub-ulp noise) is refused. The exact
//!   gate therefore never moves a price the measurement lane itself
//!   would not reproduce.
//!
//! [`round_trip`] guarantees identity by verification, not by proof.
//! [`to_tape`] applies the tape's monotonic and OHLC invariants over
//! a converted series, so a series that passes this gate is a valid
//! money-path tape and a gap report is one call away.
//!
//! Composition (ADR-0059): tape-kit 0.1 + bar-store-kit 0.4; the
//! acceptance oracle is a conformance-kit golden fixture
//! (`ohlcv.conversion.v1`).
//!
//! The numeric-cast lints are allowed at crate level BY DESIGN: this
//! crate's contract is representation conversion, so every `as` cast
//! is the point, not an accident. Correctness is carried by the
//! guards in [`scale_to`] (finite, integral, in-range, sub-scale
//! refusal) and by [`round_trip`], which verifies identity instead of
//! assuming it.

// The casts are the contract - see the justification above.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use bar_store_kit::{Bar, Interval, RowError};
use tape_kit::{Candle, Tape, TapeError, TapeMeta, Timeframe};

/// Fixed-point price scale of the money-path lane: `1e8`.
pub const PRICE_SCALE: i64 = tape_kit::PRICE_SCALE;

// Facade re-exports (ADR-0059): consumers compose against this crate
// alone - the ingredient versions are this crate's compatibility
// surface, not theirs.
pub use bar_store_kit::Bar;
pub use tape_kit::{Candle, Tape, TapeError, TapeMeta, Timeframe, UnixMs};

/// Conversion and gate failures.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// A price cannot cross into the money lane: non-finite,
    /// out of `i64` range after scaling, below scale resolution, or
    /// (for the exact gate) not exactly representable.
    #[error("price {px} refused by the {gate} gate at scale {PRICE_SCALE}")]
    Scale {
        /// The offending price.
        px: f64,
        /// Which gate refused it: `"nearest"` or `"exact"`.
        gate: &'static str,
    },
    /// The series carries no bars.
    #[error("empty series")]
    Empty,
    /// The tape lane rejected the series (monotonicity, OHLC
    /// invariant, overflow).
    #[error(transparent)]
    Tape(#[from] TapeError),
    /// The measurement lane rejected a row.
    #[error(transparent)]
    Row(#[from] RowError),
}

const GATE_NEAREST: &str = "nearest";
const GATE_EXACT: &str = "exact";

/// Scale bound: `4.5e15` scaled units (prices up to 45 million
/// units). Chosen under 2^52 so every integer this far is exact in
/// `f64` - the `<= 0.5` rounding-error bound and the canonicity check
/// both hold up to it.
const SCALE_BOUND: f64 = 4.5e15;

/// Scale one price to the money lane, or `None`.
///
/// Shared bounds: finite, scaled value within [`SCALE_BOUND`], and
/// never silently zero (`px != 0` must not scale to `0`). The exact
/// gate adds the canonicity check.
#[allow(clippy::float_cmp)] // canonicity equality IS the proof
fn scale_to(px: f64, exact: bool) -> Option<i64> {
    if !px.is_finite() {
        return None;
    }
    let scaled = px * 1.0e8;
    if scaled.abs() > SCALE_BOUND {
        return None;
    }
    let k = scaled.round() as i64;
    if px != 0.0 && k == 0 {
        return None; // sub-scale price: refuse, never zero silently
    }
    if exact && (k as f64) / 1.0e8 != px {
        return None; // float dust: not the canonical value of k/1e8
    }
    Some(k)
}

fn price_fields(bar: &Bar) -> [f64; 4] {
    [bar.open, bar.high, bar.low, bar.close]
}

/// Convert one measurement-lane bar to a money-lane candle.
///
/// Rounding policy: nearest integer at [`PRICE_SCALE`], error at most
/// `0.5` scaled unit per price; sub-scale and out-of-range prices are
/// refused, never zeroed or clamped.
///
/// # Errors
/// [`Error::Scale`] per refused price, in field order;
/// [`Error::Row`] when the OHLC invariant refuses the rounded values;
/// [`Error::NonFinite`] is folded into [`Error::Scale`].
pub fn to_candle(bar: &Bar) -> Result<Candle, Error> {
    to_candle_by(bar, GATE_NEAREST, false)
}

/// Convert with the **exact** gate: refuse any price not exactly
/// representable at [`PRICE_SCALE`] (multiples of 2^-8 only).
///
/// # Errors
/// [`Error::Scale`] per refused price, in field order; [`Error::Row`]
/// per [`to_candle`].
pub fn to_candle_exact(bar: &Bar) -> Result<Candle, Error> {
    to_candle_by(bar, GATE_EXACT, true)
}

fn to_candle_by(bar: &Bar, gate: &'static str, exact: bool) -> Result<Candle, Error> {
    let mut fields = [0_i64; 4];
    for (slot, px) in fields.iter_mut().zip(price_fields(bar)) {
        *slot = scale_to(px, exact).ok_or(Error::Scale { px, gate })?;
    }
    let volume = if bar.volume.is_finite() && bar.volume >= 0.0 {
        let v = bar.volume.round();
        if v > 1.8e19 {
            return Err(Error::Scale {
                px: bar.volume,
                gate,
            });
        }
        let widened = v as i128;
        u64::try_from(widened).map_err(|_| Error::Scale {
            px: bar.volume,
            gate,
        })?
    } else {
        return Err(Error::Scale {
            px: bar.volume,
            gate,
        });
    };
    Ok(Candle::new(
        bar.ts_ms, fields[0], fields[1], fields[2], fields[3], volume,
    )?)
}

/// Convert one money-lane candle back to the measurement lane.
///
/// The result is the nearest `f64` to the exact decimal price and may
/// differ from the original pre-conversion bar; identity is guaranteed
/// only by [`round_trip`], which verifies it.
#[must_use]
pub fn to_bar(candle: &Candle) -> Bar {
    Bar {
        ts_ms: candle.ts,
        open: candle.open as f64 / 1.0e8,
        high: candle.high as f64 / 1.0e8,
        low: candle.low as f64 / 1.0e8,
        close: candle.close as f64 / 1.0e8,
        volume: candle.volume as f64,
    }
}

/// Bar -> candle -> bar, admitting only identity.
///
/// The guaranteed round trip: the returned bar equals the input bit
/// for bit, or the conversion is refused. This is the filter for
/// "which measurement-lane bars may cross into the money lane and
/// come back unchanged".
///
/// # Errors
/// [`Error::Scale`] / [`Error::Row`] per [`to_candle`]; the same when
/// the way back is not identity.
pub fn round_trip(bar: &Bar) -> Result<Bar, Error> {
    let candle = to_candle(bar)?;
    let back = to_bar(&candle);
    if back == *bar {
        Ok(back)
    } else {
        Err(Error::Scale {
            px: bar.open,
            gate: GATE_NEAREST,
        })
    }
}

/// Map a store interval to its tape cadence.
///
/// `None` for [`Interval::Tick`]: an event tape has no bar step.
#[must_use]
pub fn cadence(interval: Interval) -> Option<Timeframe> {
    match interval {
        Interval::Tick => None,
        Interval::S1 => Some(Timeframe::CustomMs(1_000)),
        Interval::M1 => Some(Timeframe::OneMinute),
        Interval::M5 => Some(Timeframe::FiveMinutes),
        Interval::M15 => Some(Timeframe::CustomMs(900_000)),
        Interval::H1 => Some(Timeframe::OneHour),
        Interval::H4 => Some(Timeframe::CustomMs(3_600_000 * 4)),
        Interval::D1 => Some(Timeframe::Daily),
    }
}

/// Convert and validate a whole series into a money-lane tape.
///
/// Every bar must convert ([`to_candle`]) and the tape's invariants
/// must hold ([`Tape::new`]: strictly increasing timestamps, OHLC
/// integrity). Gap reporting is the caller's next step:
/// `tape.detect_gaps(ignore_weekends)` on the returned tape.
///
/// # Errors
/// [`Error::Empty`] on an empty series or a tick interval; per-bar
/// conversion errors in field order; [`Error::Tape`] for sequence
/// violations.
pub fn to_tape(
    symbol: &str,
    source: &str,
    interval: Interval,
    bars: &[Bar],
) -> Result<Tape, Error> {
    if cadence(interval).is_none() || bars.is_empty() {
        return Err(Error::Empty);
    }
    let mut candles = Vec::with_capacity(bars.len());
    for bar in bars {
        candles.push(to_candle(bar)?);
    }
    let timeframe = cadence(interval).unwrap_or(Timeframe::OneMinute);
    let meta = TapeMeta::new(symbol, timeframe, source);
    Ok(Tape::new(meta, candles)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(ts: i64, o: f64, h: f64, l: f64, c: f64, v: f64) -> Bar {
        Bar::new(ts, o, h, l, c, v).unwrap()
    }

    #[test]
    fn nearest_gate_converts_decimals() {
        let b = bar(1_700_000_000_000, 123.456789, 124.0, 123.0, 123.5, 1_000.0);
        let c = to_candle(&b).unwrap();
        assert_eq!(c.open, 12_345_678_900);
        assert_eq!(c.ts, b.ts_ms);
        assert_eq!(c.volume, 1_000);
    }

    #[test]
    fn exact_gate_accepts_honest_decimals_and_refuses_dust() {
        // Honest decimal: canonical nearest f64 of 12345678900e-8.
        let b = bar(1, 123.456789, 124.0, 123.0, 123.5, 1.0);
        let c = to_candle_exact(&b).unwrap();
        assert_eq!(c.open, 12_345_678_900);

        // Binary fraction too (99.25 = 99 + 1/4).
        let b = bar(2, 99.25, 100.125, 98.5, 99.75, 1.0);
        assert_eq!(to_candle_exact(&b).unwrap().open, 9_925_000_000);

        // Float dust: the 0.1 + 0.2 artifact is not the canonical f64
        // of 30000000e-8 - the exact gate refuses it, the nearest
        // gate converts it under its declared policy.
        let dust = 0.1 + 0.2;
        let b = bar(3, dust, 1.0, 0.0, 0.75, 1.0);
        assert!(to_candle_exact(&b).is_err());
        assert_eq!(to_candle(&b).unwrap().open, 30_000_000);
    }

    #[test]
    fn sub_scale_prices_are_refused_not_zeroed() {
        // 0.000000001 * 1e8 = 0.1: below resolution under both gates.
        // (low = 0.0 keeps the bar's own OHLC contract valid.)
        let b = bar(1, 0.000000001, 1.0, 0.0, 0.75, 1.0);
        assert_eq!(
            to_candle(&b),
            Err(Error::Scale {
                px: 0.000000001,
                gate: GATE_NEAREST,
            })
        );
        assert!(to_candle_exact(&b).is_err());
    }

    #[test]
    fn non_finite_is_refused() {
        let b = Bar {
            ts_ms: 1,
            open: f64::NAN,
            high: 2.0,
            low: 1.0,
            close: 1.5,
            volume: 1.0,
        };
        assert!(matches!(to_candle(&b), Err(Error::Scale { .. })));
    }

    #[test]
    fn magnitude_overflow_is_refused() {
        let b = bar(1, 1.0e30, 1.0e30, 1.0e30, 1.0e30, 1.0);
        assert!(matches!(to_candle(&b), Err(Error::Scale { .. })));
    }

    #[test]
    fn round_trip_identity_on_representable_bars() {
        let b = bar(42, 99.25, 100.125, 98.5, 99.75, 2_500.0);
        assert_eq!(round_trip(&b), Ok(b));
    }

    #[test]
    fn round_trip_refuses_float_dust() {
        // Dust prices do not come back as themselves: identity fails.
        let b = bar(42, 0.1 + 0.2, 1.0, 0.0, 0.5, 1.0);
        assert!(round_trip(&b).is_err());
    }

    #[test]
    fn cadence_table() {
        assert_eq!(cadence(Interval::M1), Some(Timeframe::OneMinute));
        assert_eq!(cadence(Interval::M5), Some(Timeframe::FiveMinutes));
        assert_eq!(cadence(Interval::H1), Some(Timeframe::OneHour));
        assert_eq!(cadence(Interval::D1), Some(Timeframe::Daily));
        assert_eq!(cadence(Interval::M15), Some(Timeframe::CustomMs(900_000)));
        assert_eq!(
            cadence(Interval::H4),
            Some(Timeframe::CustomMs(3_600_000 * 4))
        );
        assert_eq!(cadence(Interval::S1), Some(Timeframe::CustomMs(1_000)));
        assert_eq!(cadence(Interval::Tick), None);
    }

    #[test]
    fn to_tape_happy_path_and_monotonic_gate() {
        let bars = vec![
            bar(1_000, 10.0, 11.0, 9.5, 10.5, 100.0),
            bar(61_000, 10.5, 12.0, 10.25, 11.0, 150.0),
        ];
        let tape = to_tape("SPY", "test:ohlcv-kit", Interval::M1, &bars).unwrap();
        assert_eq!(tape.candles().len(), 2);
        assert_eq!(tape.start(), 1_000);

        let bad = vec![
            bar(2_000, 10.0, 11.0, 9.5, 10.5, 100.0),
            bar(1_000, 10.0, 11.0, 9.5, 10.5, 100.0),
        ];
        assert!(matches!(
            to_tape("SPY", "test:ohlcv-kit", Interval::M1, &bad),
            Err(Error::Tape(TapeError::NonMonotonic { .. }))
        ));
    }

    #[test]
    fn tick_series_has_no_tape_form() {
        let bars = vec![bar(1_000, 10.0, 11.0, 9.5, 10.5, 100.0)];
        assert!(to_tape("SPY", "t", Interval::Tick, &bars).is_err());
    }

    #[test]
    fn empty_series_is_refused() {
        assert_eq!(
            to_tape("SPY", "t", Interval::M1, &[]).unwrap_err(),
            Error::Empty
        );
    }
}

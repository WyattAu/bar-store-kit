# ohlcv-kit

Validated bridge between the estate's two OHLCV lanes: the fixed-point
money-path lane (`tape-kit`, `i64` at scale 1e8) and the measurement
lane (`bar-store-kit`, `f64` inside the estate.data envelope).

Contract:

- `to_candle` — nearest-integer conversion, error bound `<= 0.5`
  scaled unit per price; sub-scale prices are refused, never silently
  zeroed.
- `to_candle_exact` — refuses any price not exactly representable at
  the estate scale (multiples of 2^-8 only).
- `round_trip` — bar → candle → bar, admitting identity only.
- `cadence` — `bar-store-kit::Interval` → `tape-kit::Timeframe`.
- `to_tape` — whole-series conversion under the tape's monotonic and
  OHLC invariants; gaps are one `detect_gaps` call away.

Acceptance oracle: `tests/fixtures/conversion.json`
(`ohlcv.conversion.v1`), read through conformance-kit.

Composition of tape-kit 0.1 + bar-store-kit 0.4 — decision record:
ADR-0059 (engineering-standards). Layer: L2 (domain composition, no IO).

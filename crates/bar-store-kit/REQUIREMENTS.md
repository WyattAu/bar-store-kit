# REQUIREMENTS - bar-store-kit

The contract this crate claims, and where each claim is checked.

## Value contract (rows)

| Rule | Checked by |
|---|---|
| all price/size/volume fields finite | unit tests per type + proptest `non_finite_fields_are_rejected` |
| `ts_ms >= 0` | unit tests + proptest `negative_timestamp_is_rejected` |
| `high >= max(open, close)` | unit tests + proptest `high_below_body_is_rejected` |
| `low <= min(open, close)` | unit tests + proptest `low_above_body_is_rejected` |
| `volume >= 0` (bar), `size >= 0` (tick) | unit tests + proptest `negative_volume_is_rejected` |
| `price >= 0` (tick) | unit test |

Not model-checked: kani 0.67 / CBMC has no usable symbolic floating-point
support. The f64 rules are proptest-carried.

## Ordering contract

| Rule | Checked by |
|---|---|
| strictly increasing timestamps across a file | proptest `read_rejects_duplicate_timestamps`, `read_rejects_reversed_timestamps`; edges `same_millisecond_ticks_are_refused_by_the_strict_contract` |
| append refuses duplicate / older timestamps | proptest `append_rejects_duplicate_and_older` |
| `check_next` is Ok iff strictly increasing | kani `check_next_is_exactly_strictly_increasing` (A3) |

## Envelope contract

| Rule | Checked by |
|---|---|
| estate.data v1 fields, kind `bar-store.<symbol>.<interval>` | edges `envelope_is_estate_data_v1_shape`, proptest `kind_mismatch_is_refused` |
| a newer `ver` is refused loudly | proptest `newer_envelope_version_is_refused` |
| serde roundtrip | proptest `bar_serde_roundtrip`, `tick_serde_roundtrip`, `record_serde_roundtrip` |
| file roundtrip | proptest `file_roundtrip_is_the_identity` |

## Time formatting

| Rule | Checked by |
|---|---|
| civil-date roundtrip over `0..=2932896` days | kani `civil_days_roundtrip_bounded` (A3) |
| clock fields in range for any remainder in one day | kani `clock_parts_are_in_range` (A3) |
| known dates and the year-9999 boundary | unit tests in `src/time.rs`, edges `rfc3339_range_is_documented_and_bounded` |

## Kani scope note

Verified with cargo-kani 0.67.0 (`make verify`). The three harnesses are
bounded integer proofs: no loops, no allocation, no symbolic floats.

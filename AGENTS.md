# AGENTS.md

bar-store-kit: versioned time-series storage (bars and ticks) inside the
estate.data envelope. Leaf crate (L0): std + serde only, tier-A lints.

## The contract
- The envelope is estate.data v1 (`fmt`/`ver`/`kind`/`updated_at`/`data`),
  kind `bar-store.<symbol>.<interval>`. A newer `ver` is refused loudly,
  never parsed best-effort (the estate data standard).
- Rows are validated on construction AND on every read/write: finite
  values, `ts_ms >= 0`, `high >= max(open, close)`, `low <= min(open, close)`,
  `volume >= 0`, `size >= 0`. Do not loosen a rule to make a tape pass:
  report the asset instead (the data-quality gate owns the worklist).
- Timestamps are strictly increasing across a whole file. Duplicates and
  reversals are typed errors on read and on append.
- Legacy bare tapes read through serde aliases; a file is either
  enveloped or legacy, never mixed. String-encoded numbers are refused:
  the adapter coerces before the row reaches the store.
- `serde_json` needs `float_roundtrip`: the default parser is best-effort
  and changes some f64 values. A store must be lossless.
- A snapshot is a manifest over a data directory (`kind =
  bar-store.snapshot`): SHA-256 per file plus a content hash over the
  sorted `(path, hash)` list. `verify` refuses any mutation, `load` hands
  out a reader only after verification, and identity is content (mtime
  is provenance, never compared).

## Gates
- `make ci` = fmt-check, clippy -D warnings, build, nextest, cargo kani.
- Kani harnesses live in `src/verify.rs` (bounded integer math only; f64
  is proptest-carried because CBMC has no usable symbolic float support).
- CI pins rust-kit (tier a) + kani 0.67.0; rerun `make verify` after any
  change to `check_next`, the civil-date math, or the clock split.

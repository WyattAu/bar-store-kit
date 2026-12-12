# Changelog

## 0.2.0

- Additive: the Q1-3 data-quality gate, a `quality` module plus the
  `bar-quality` CLI. Checks: C1 parse (string-encoded numbers coerced
  and reported), C2 monotonic, C3 duplicate timestamps and exact
  duplicate rows (bounded tracking, `truncated` reported), C4 gaps
  (nominal interval parameter, 10 largest kept), C5 staleness, C6
  outliers (non-positive price, negative size, trailing-window
  log-return jumps), C7 schema (reported per row, never rejected). A
  `Findings` per file serializes into the estate.data envelope
  (`kind = bar-quality.report`). Kani harness for the window ring index;
  property tests for a clean tape, each corruption class, and hostile
  bytes.

## 0.1.0

- Initial release: `Bar`/`Tick`/`Side`/`Interval`/`Provenance`/`Row`/
  `SeriesEnvelope`/`Record`/`SeriesSpec`, the estate.data v1 envelope
  (`kind = bar-store.<symbol>.<interval>`), append-only JSONL store with
  `read_series`/`read_bars`/`read_ticks`/`append`/`append_with`, strict
  row validation, strictly increasing timestamp enforcement, loud
  newer-version refusal, and legacy bare-tape aliases.

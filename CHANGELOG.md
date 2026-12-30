# Changelog

## 0.4.0

- Added: units-kit dependency — unit constants adopt the estate home.
  `MS_PER_DAY` derives from `units_kit::time::SECS_PER_DAY`, and all
  day-span literals (interval D1, quality defaults and duration parsing)
  route through it. Breaking for dependents: new dependency on a 0.x
  crate (0.3.0 -> 0.4.0).

## 0.3.0

- Additive: Q1-5 snapshot and replay. `snapshot`/`snapshot_at` hash a data
  directory into a manifest, `verify` recomputes and refuses any
  mutation, and `load` returns a `SnapshotReader` only after
  verification (the immutable-input contract). The manifest is an
  estate.data envelope (`kind = bar-store.snapshot`): per-file relative
  path, size, mtime and SHA-256, plus a content hash over the sorted
  `(path, hash)` list. `Mutation` names every refusal class (modified,
  resized, added, removed, manifest tampered/kind/version/hash/unsorted,
  duplicate or unsafe path, depth exceeded, non-UTF-8 path, unsupported
  entry, empty, not listed). SHA-256 is implemented in-crate (the crate
  stays L0: std + serde only) with NIST vectors. New `bar-snapshot` CLI:
  `take <dir> <manifest>` / `verify <dir> <manifest>`. Kani: padding is
  block-aligned for every buffered length (streaming equivalence is
  unit-tested at every chunk size; CBMC cannot unwind the update loop on
  a symbolic split). Property tests: roundtrip determinism, each
  mutation class, manifest tamper classes, hostile manifest bytes, path
  traversal. Replay test: one snapshot, two studies (quality findings +
  mean close, library and CLI), byte-identical output.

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

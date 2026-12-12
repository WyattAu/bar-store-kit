# bar-store-kit

Versioned, validated storage for time series: OHLCV bars and trade ticks
inside the estate.data envelope. One series per file, append-only JSONL,
strict on read and write.

Part of the [WyattAu](https://github.com/WyattAu) `-kit` leaf family.
Sprint Q1-2 of the quant workshop roadmap: one storage contract for the
tick/bar tapes instead of per-script ad hoc JSONL.

## Contract

- **Envelope**: every line is an estate.data v1 record
  (`fmt`/`ver`/`kind`/`updated_at`/`data`) with
  `kind = bar-store.<symbol>.<interval>`; a newer `ver` is refused
  loudly, never misread.
- **Rows**: `Bar { ts_ms, open, high, low, close, volume }` or
  `Tick { ts_ms, price, size, side }`, validated: finite values,
  `ts_ms >= 0`, `high >= max(open, close)`, `low <= min(open, close)`,
  `volume >= 0`, `size >= 0`.
- **Order**: timestamps strictly increasing across the whole file.
  Duplicates and reversals are refused on read and on append.
- **Legacy**: existing bare tapes (`t/o/h/l/c/v`, `px/sz/side`) read
  through serde aliases; a file is either enveloped or legacy, never
  mixed. String-encoded numbers are the adapter's job to coerce.

## Adoption status

Real-asset scan (2026-12-12, trade-tester data plane):

| asset family | verdict |
|---|---|
| `hl/candles-1h-*.jsonl` (199 files) | validates; adopted by trading-kit |
| `binance/BTCUSDT-1d.jsonl` | validates |
| `updown/binance-1s.jsonl` | fails: duplicate timestamps (2515), unparsable rows (120) |
| `hl/record/trades-*.jsonl` | fails: same-millisecond fills, timestamp reversals, exact duplicate rows |

The failures are the data-quality gate's worklist, not a contract
loosening: a tape that cannot meet strictly increasing timestamps is
not silently accepted.

## Quality gate

The `bar-quality` CLI (and the `quality` module) runs the Q1-3 checks
before any research consumes a tape: C1 parse, C2 monotonic, C3
duplicate timestamps and exact duplicate rows, C4 gaps, C5 staleness,
C6 outliers, C7 schema. It reports instead of refusing, so historical
captures can be triaged without weakening the store contract.

```
bar-quality <path>... [--interval 1s] [--stale-after 24h] [--json out]
```

A `-` path reads stdin (`zstd -dc tape.zst | bar-quality -`). The
verdict is `quarantine` on parse failures, reversals, duplicates,
absolute outliers, schema violations, or (bar tapes) gaps; log-return
jumps and staleness are advisory columns. `--json out` writes the
estate.data envelope `kind = bar-quality.report`.

## Snapshot and replay

Research inputs are immutable: `snapshot(dir, manifest)` hashes every
file in a data directory into a manifest (estate.data envelope,
`kind = bar-store.snapshot`) recording each relative path, size, mtime
and SHA-256, plus a top-level content hash over the sorted
`(path, hash)` list. `verify(dir, &manifest)` recomputes the directory
and refuses any mutation (modified, resized, added, removed, or a
tampered manifest), naming the first offender. `load(dir, &manifest)`
returns a `SnapshotReader` only after verification, and `read` re-checks
bytes against the manifest.

```
bar-snapshot take   <dir> <manifest>
bar-snapshot verify <dir> <manifest>
```

Identity is content: mtime is recorded as provenance only. The walk is
bounded (`MAX_DEPTH`), symlinks are refused, and the manifest path must
lie outside the snapshotted directory. `tests/replay.rs` is the gate:
one snapshot, the same study run twice, byte-identical output.

## Layout

```
crates/bar-store-kit/   the library (types, envelope, store, quality, kani harnesses)
```

## Gates

`make ci` = fmt-check, clippy `-D warnings`, build, nextest, `cargo kani`.
CI runs the pinned estate rust-kit workflow (tier a) plus the kani job.

License: Apache-2.0.

# bar-store-kit

Versioned, validated storage for time series: OHLCV bars and trade ticks
inside the estate.data envelope. One series per file, append-only JSONL.

Part of the [WyattAu](https://github.com/WyattAu) `-kit` leaf family.

## Why

The quant estate stores market data as ad hoc JSONL: candles as
`{coin,t,o,h,l,c,v,n}`, daily bars as `{t,o,h,l,c,v}`, trades as
`{px:"...",sz:"...",side:"B",time}`, 1s bars as `{E,t,o,...,x}`. Every
producer and consumer re-invents the schema, the timestamp unit, and the
validation - and none of them checks monotonicity or duplicates (the
Q1-1 inventory measured 49 assets, schema drift flagged on nearly every
tape family). This crate is the one storage contract: typed rows, one
envelope, validation on every read and write.

## File format

One series per file, append-only JSONL. Every non-empty line is one
estate.data v1 record:

```json
{"fmt":"estate.data","ver":1,"kind":"bar-store.BTC.1h","updated_at":"2026-12-12T00:00:00Z","data":{"symbol":"BTC","interval":"1h","provenance":{"source":"hyperliquid","fetched_at_ms":1794459600000},"rows":[{"ts_ms":1794459600000,"open":73702.0,"high":73702.0,"low":73500.0,"close":73559.0,"volume":330.82}]}}
```

- `kind` is `bar-store.<symbol>.<interval>`; every record of a file must
  carry the same kind.
- `rows` may be bars or ticks, but the row type must match the interval
  (`tick` = tick rows, every bar interval = bar rows).
- A newer `ver` is refused loudly: a reader that does not know a version
  must not guess at its payload.
- Legacy bare-row tapes are accepted read-only through serde aliases
  (`t/o/h/l/c/v`, `px/sz/side`, `time`); a file is either enveloped or
  legacy, never mixed.

JSONL was chosen over one JSON document because it is
streaming-friendly (one row of memory per line), line-diff-friendly (a
batch is one line), and append-only (one `O_APPEND` write per batch, no
rewrite of history).

## API

| Item | Contract |
|---|---|
| `Bar { ts_ms, open, high, low, close, volume }` | `new`/`validate`: finite, `ts >= 0`, `high >= max(o,c)`, `low <= min(o,c)`, `volume >= 0` |
| `Tick { ts_ms, price, size, side }` | `new`/`validate`: finite, `ts >= 0`, `price >= 0`, `size >= 0` |
| `Side` | `Buy` / `Sell` (accepts `B`/`A`/`S`) |
| `Interval` | `Tick`, `1s`, `1m`, `5m`, `15m`, `1h`, `4h`, `1d` |
| `Provenance { source, fetched_at_ms }` | source non-empty, fetch time `>= 0` |
| `Row` | `Bar` or `Tick` |
| `SeriesEnvelope { symbol, interval, provenance, rows }` | the `data` payload |
| `Record { fmt, ver, kind, updated_at, data }` | one envelope line; `validate(line)` |
| `SeriesSpec { symbol, interval }` | `kind()` = `bar-store.<symbol>.<interval>` |
| `check_next(previous, ts)` | strictly increasing or typed error |
| `read_series(path)` / `read_bars(path)` / `read_ticks(path)` | validate every line, return rows |
| `append(path, ...)` / `append_with(path, ..., updated_at)` | validate batch, refuse non-monotonic / duplicate ts |
| `snapshot(dir, manifest)` / `snapshot_at(dir, manifest, stamp)` | hash every file into an estate.data manifest (`kind = bar-store.snapshot`) |
| `verify(dir, &manifest)` | recompute and refuse any mutation, naming the first offender |
| `load(dir, &manifest)` | `SnapshotReader`, handed out only after verification |
| `Manifest` / `FileEntry` / `Verified` / `Mutation` | the manifest document, its per-file entries, the verified summary, the refusal classes |
| `rfc3339_from_unix_ms(ms)` | `YYYY-MM-DDTHH:MM:SSZ`, `None` outside `0..=year 9999` |
| `now_rfc3339()` | current UTC time |

Errors: `RowError` for one row's value contract, `Error` for everything
else (with the 1-based line number where the failure is line-local).

## Verification

- Unit tests: every rule per type, serde shape, envelope shape.
- Property tests (`tests/props.rs`, 15 properties): serde roundtrips,
  each validation rule's rejection, duplicate and reversal rejection on
  read, duplicate and older rejection on append, newer-version refusal,
  kind mismatch, file roundtrip.
- Kani (`src/verify.rs`, 4 harnesses): ordering-rule completeness over
  the full i64 domain, civil-date roundtrip over the documented day
  range, clock-field ranges, SHA-256 padding block alignment. The f64
  contract is proptest-carried (CBMC has no usable symbolic float
  support); SHA-256 streaming equivalence is unit-tested at every chunk
  size (CBMC cannot unwind the update loop on a symbolic split).
- Snapshot tests: roundtrip determinism, every mutation class (edited
  bytes, resized, extra file, removed file), manifest tamper classes,
  hostile manifest bytes, path traversal, depth bound, symlink refusal.
  `tests/replay.rs` is the Q1-5 gate: one snapshot, the same study run
  twice (library and CLI), byte-identical output.

## Adoption

The smallest existing loader in trade-tester is
`trading_kit::stats::load_closes_log_returns` (candles JSONL `t`/`c`).
It now reads through `bar_store_kit::read_bars`; a parity test compares the
new output against the frozen legacy implementation on the real tapes.

Adoption scan over the live data plane: `hl/candles-1h-*` (199 files)
and `binance/BTCUSDT-1d` validate; `updown/binance-1s` fails on
duplicate timestamps and unparsable rows; the trade tapes fail on
same-millisecond fills, timestamp reversals, and exact duplicate rows.
Those assets are reported, not silently accepted: they are the
data-quality gate's worklist.

## Status

0.3.0. License: Apache-2.0.

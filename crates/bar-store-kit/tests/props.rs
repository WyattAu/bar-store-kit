//! Property ladder: the laws the README claims, sampled by proptest
//! (the kani harnesses in `src/verify.rs` cover the bounded integer
//! decision math exhaustively; the f64 contract is sampled here).

#![forbid(unsafe_code)]
// Tests assert with panic-backed macros; the lib target keeps every deny.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bar_store_kit::{
    append_with, read_bars, read_series, Bar, Error, Interval, Provenance, Record, Row, RowError,
    SeriesSpec, Side, Tick,
};
use proptest::prelude::*;
use std::path::{Path, PathBuf};

fn ts() -> impl Strategy<Value = i64> {
    0i64..=4_000_000_000_000
}

fn bounded_f64() -> impl Strategy<Value = f64> {
    any::<f64>().prop_filter("finite and bounded", |x| x.is_finite() && x.abs() <= 1e12)
}

fn non_negative() -> impl Strategy<Value = f64> {
    0.0f64..=1e9
}

fn absurd() -> impl Strategy<Value = f64> {
    prop_oneof![Just(f64::NAN), Just(f64::INFINITY), Just(f64::NEG_INFINITY)]
}

fn bar_at(t: i64) -> impl Strategy<Value = Bar> {
    (
        bounded_f64(),
        bounded_f64(),
        non_negative(),
        non_negative(),
        non_negative(),
    )
        .prop_map(move |(open, close, up, down, volume)| {
            let high = open.max(close) + up;
            let low = open.min(close) - down;
            Bar::new(t, open, high, low, close, volume).unwrap()
        })
}

fn increasing_ts() -> impl Strategy<Value = Vec<i64>> {
    proptest::collection::vec(0i64..=1_000_000, 1..=8).prop_map(|gaps| {
        let mut acc = 0i64;
        gaps.into_iter()
            .map(|g| {
                acc = acc.saturating_add(g).saturating_add(1);
                acc
            })
            .collect()
    })
}

fn bar_series() -> impl Strategy<Value = Vec<Bar>> {
    increasing_ts().prop_flat_map(|times| {
        let strategies: Vec<_> = times.into_iter().map(bar_at).collect();
        strategies
    })
}

fn temp_path(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    (dir, path)
}

fn write_lines(path: &Path, lines: &[String]) {
    let mut body = String::new();
    for line in lines {
        body.push_str(line);
        body.push('\n');
    }
    std::fs::write(path, body).unwrap();
}

fn spec() -> SeriesSpec {
    SeriesSpec::new("BTC", Interval::H1).unwrap()
}

fn provenance() -> Provenance {
    Provenance::new("hyperliquid", 1).unwrap()
}

fn row_lines(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .map(|r| serde_json::to_string(r).unwrap())
        .collect()
}

proptest! {
    #[test]
    fn bar_serde_roundtrip(bar in ts().prop_flat_map(bar_at)) {
        let json = serde_json::to_string(&bar).unwrap();
        let back: Bar = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(back, bar);
    }

    #[test]
    fn tick_serde_roundtrip(t in ts(), price in non_negative(), size in non_negative(), buy in any::<bool>()) {
        let side = if buy { Side::Buy } else { Side::Sell };
        let tick = Tick::new(t, price, size, side).unwrap();
        let json = serde_json::to_string(&tick).unwrap();
        let back: Tick = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(back, tick);
    }

    #[test]
    fn record_serde_roundtrip(bars in bar_series()) {
        let rows: Vec<Row> = bars.into_iter().map(Row::Bar).collect();
        let record = Record::new(&spec(), &provenance(), rows, "2026-12-12T00:00:00Z").unwrap();
        let line = serde_json::to_string(&record).unwrap();
        let back: Record = serde_json::from_str(&line).unwrap();
        prop_assert_eq!(back, record);
    }

    #[test]
    fn legacy_aliases_parse_to_the_canonical_bar(bar in ts().prop_flat_map(bar_at)) {
        let legacy = format!(
            r#"{{"t":{},"o":{},"h":{},"l":{},"c":{},"v":{},"n":7}}"#,
            bar.ts_ms, bar.open, bar.high, bar.low, bar.close, bar.volume
        );
        let parsed: Bar = serde_json::from_str(&legacy).unwrap();
        prop_assert_eq!(parsed, bar);
    }

    #[test]
    fn non_finite_fields_are_rejected(
        field in 0usize..5,
        bad in absurd(),
        t in ts(),
        open in bounded_f64(),
        high in bounded_f64(),
        low in bounded_f64(),
        close in bounded_f64(),
        volume in non_negative(),
    ) {
        let mut vals = [open, high, low, close, volume];
        vals[field] = bad;
        let bar = Bar { ts_ms: t, open: vals[0], high: vals[1], low: vals[2], close: vals[3], volume: vals[4] };
        let names = ["open", "high", "low", "close", "volume"];
        prop_assert_eq!(bar.validate(), Err(RowError::NonFinite { field: names[field] }));
    }

    #[test]
    fn negative_timestamp_is_rejected(t in i64::MIN..0, bar_seed in ts().prop_flat_map(bar_at)) {
        let bar = Bar { ts_ms: t, ..bar_seed };
        prop_assert_eq!(bar.validate(), Err(RowError::NegativeTimestamp));
    }

    #[test]
    fn negative_volume_is_rejected(v in any::<f64>().prop_filter("negative finite", |x| x.is_finite() && *x < 0.0), bar_seed in ts().prop_flat_map(bar_at)) {
        let bar = Bar { volume: v, ..bar_seed };
        prop_assert_eq!(bar.validate(), Err(RowError::NegativeVolume));
    }

    #[test]
    fn high_below_body_is_rejected(
        open in bounded_f64(),
        close in bounded_f64(),
        delta in 0.0f64..=1e9,
        t in ts(),
    ) {
        prop_assume!(delta > 0.0);
        let high = open.max(close) - delta;
        let bar = Bar { ts_ms: t, open, high, low: open.min(close) - 1.0, close, volume: 1.0 };
        prop_assert_eq!(bar.validate(), Err(RowError::HighBelowBody));
    }

    #[test]
    fn low_above_body_is_rejected(
        open in bounded_f64(),
        close in bounded_f64(),
        delta in 0.0f64..=1e9,
        t in ts(),
    ) {
        prop_assume!(delta > 0.0);
        let low = open.min(close) + delta;
        let bar = Bar { ts_ms: t, open, high: open.max(close) + 1.0, low, close, volume: 1.0 };
        prop_assert_eq!(bar.validate(), Err(RowError::LowAboveBody));
    }

    #[test]
    fn read_rejects_duplicate_timestamps(bar in ts().prop_flat_map(bar_at)) {
        let (_dir, path) = temp_path("dup.jsonl");
        write_lines(&path, &row_lines(&[Row::Bar(bar), Row::Bar(bar)]));
        let duplicate = matches!(read_series(&path), Err(Error::DuplicateTimestamp { .. }));
        prop_assert!(duplicate);
    }

    #[test]
    fn read_rejects_reversed_timestamps(t in 1i64..=4_000_000_000_000, back in 1i64..=1_000_000) {
        let earlier = Bar::new(t - back.min(t), 1.0, 2.0, 0.5, 1.5, 1.0).unwrap();
        let later = Bar::new(t, 1.0, 2.0, 0.5, 1.5, 1.0).unwrap();
        let (_dir, path) = temp_path("rev.jsonl");
        write_lines(&path, &row_lines(&[Row::Bar(later), Row::Bar(earlier)]));
        let reversed = matches!(read_series(&path), Err(Error::NotMonotonic { .. }));
        prop_assert!(reversed);
    }

    #[test]
    fn append_rejects_duplicate_and_older(bars in bar_series()) {
        let (_dir, path) = temp_path("append.jsonl");
        let first: Vec<Row> = bars.iter().copied().map(Row::Bar).collect();
        append_with(&path, &spec(), &provenance(), &first, "2026-12-12T00:00:00Z").unwrap();
        let last = bars[bars.len() - 1];
        let same = vec![Row::Bar(last)];
        let duplicate = matches!(
            append_with(&path, &spec(), &provenance(), &same, "2026-12-12T00:00:01Z"),
            Err(Error::DuplicateTimestamp { .. })
        );
        prop_assert!(duplicate);
        if last.ts_ms > 0 {
            let older = vec![Row::Bar(Bar { ts_ms: last.ts_ms - 1, ..last })];
            let reversed = matches!(
                append_with(&path, &spec(), &provenance(), &older, "2026-12-12T00:00:02Z"),
                Err(Error::NotMonotonic { .. })
            );
            prop_assert!(reversed);
        }
    }

    #[test]
    fn newer_envelope_version_is_refused(bars in bar_series(), ver in 2u32..=u32::MAX) {
        let rows: Vec<Row> = bars.into_iter().map(Row::Bar).collect();
        let record = Record::new(&spec(), &provenance(), rows, "2026-12-12T00:00:00Z").unwrap();
        let mut value = serde_json::to_value(record).unwrap();
        value["ver"] = serde_json::json!(ver);
        let (_dir, path) = temp_path("ver.jsonl");
        write_lines(&path, &[serde_json::to_string(&value).unwrap()]);
        let refused = matches!(read_series(&path), Err(Error::VersionTooNew { ver: v, known: 1, .. }) if v == ver);
        prop_assert!(refused);
    }

    #[test]
    fn kind_mismatch_is_refused(bars in bar_series()) {
        let rows: Vec<Row> = bars.into_iter().map(Row::Bar).collect();
        let record = Record::new(&spec(), &provenance(), rows, "2026-12-12T00:00:00Z").unwrap();
        let mut value = serde_json::to_value(record).unwrap();
        value["kind"] = serde_json::json!("bar-store.ETH.1h");
        let (_dir, path) = temp_path("kind.jsonl");
        write_lines(&path, &[serde_json::to_string(&value).unwrap()]);
        let mismatch = matches!(read_series(&path), Err(Error::KindMismatch { .. }));
        prop_assert!(mismatch);
    }

    #[test]
    fn file_roundtrip_is_the_identity(bars in bar_series()) {
        let (_dir, path) = temp_path("roundtrip.jsonl");
        let rows: Vec<Row> = bars.iter().copied().map(Row::Bar).collect();
        append_with(&path, &spec(), &provenance(), &rows, "2026-12-12T00:00:00Z").unwrap();
        let read = read_bars(&path).unwrap();
        prop_assert_eq!(read, bars);
        let series = read_series(&path).unwrap();
        prop_assert_eq!(series.symbol.as_deref(), Some("BTC"));
        prop_assert_eq!(series.interval, Some(Interval::H1));
        prop_assert_eq!(series.provenance.len(), 1);
    }
}

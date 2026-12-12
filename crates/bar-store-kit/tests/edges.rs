//! Concrete edges: file shapes, refusals, and the legacy adoption path.

#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bar_store_kit::{
    append_with, read_bars, read_series, read_ticks, Bar, Error, Interval, Provenance, Record, Row,
    SeriesSpec, Side, Tick,
};
use std::path::PathBuf;

fn temp_path(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    (dir, path)
}

fn bar(ts: i64) -> Bar {
    Bar::new(ts, 1.0, 2.0, 0.5, 1.5, 10.0).unwrap()
}

fn spec(symbol: &str, interval: Interval) -> SeriesSpec {
    SeriesSpec::new(symbol, interval).unwrap()
}

fn prov() -> Provenance {
    Provenance::new("test", 0).unwrap()
}

#[test]
fn empty_and_blank_files_read_empty() {
    let (_d, path) = temp_path("empty.jsonl");
    std::fs::write(&path, "").unwrap();
    assert_eq!(read_series(&path).unwrap().rows, Vec::new());
    std::fs::write(&path, "\n\n  \n").unwrap();
    assert_eq!(read_series(&path).unwrap().rows, Vec::new());
}

#[test]
fn missing_file_is_an_io_error() {
    let (_d, path) = temp_path("missing.jsonl");
    assert!(matches!(read_series(&path), Err(Error::Io(_))));
}

#[test]
fn legacy_bar_tape_reads_through_read_bars() {
    let (_d, path) = temp_path("legacy.jsonl");
    std::fs::write(
        &path,
        "{\"coin\":\"BTC\",\"t\":1000,\"o\":1.0,\"h\":2.0,\"l\":0.5,\"c\":1.5,\"v\":3.0,\"n\":42}\n\
         {\"coin\":\"BTC\",\"t\":2000,\"o\":1.5,\"h\":2.5,\"l\":1.0,\"c\":2.0,\"v\":4.0,\"n\":43}\n",
    )
    .unwrap();
    let bars = read_bars(&path).unwrap();
    assert_eq!(
        bars,
        vec![
            Bar::new(1000, 1.0, 2.0, 0.5, 1.5, 3.0).unwrap(),
            Bar::new(2000, 1.5, 2.5, 1.0, 2.0, 4.0).unwrap()
        ]
    );
}

#[test]
fn legacy_tick_tape_reads_through_read_ticks() {
    let (_d, path) = temp_path("ticks.jsonl");
    std::fs::write(
        &path,
        "{\"px\":10.0,\"side\":\"B\",\"sz\":1.0,\"time\":1000}\n\
         {\"px\":9.5,\"side\":\"A\",\"sz\":2.0,\"time\":2000}\n",
    )
    .unwrap();
    let ticks = read_ticks(&path).unwrap();
    assert_eq!(
        ticks,
        vec![
            Tick::new(1000, 10.0, 1.0, Side::Buy).unwrap(),
            Tick::new(2000, 9.5, 2.0, Side::Sell).unwrap()
        ]
    );
}

#[test]
fn read_bars_refuses_a_tick_series_and_vice_versa() {
    let (_d, path) = temp_path("ticks2.jsonl");
    std::fs::write(
        &path,
        "{\"px\":10.0,\"side\":\"B\",\"sz\":1.0,\"time\":1000}\n",
    )
    .unwrap();
    assert!(matches!(read_bars(&path), Err(Error::NotBars)));
    let (_d2, bar_path) = temp_path("bars2.jsonl");
    std::fs::write(
        &bar_path,
        "{\"t\":1000,\"o\":1.0,\"h\":2.0,\"l\":0.5,\"c\":1.5,\"v\":1.0}\n",
    )
    .unwrap();
    assert!(matches!(read_ticks(&bar_path), Err(Error::NotTicks)));
}

#[test]
fn mixed_envelope_and_legacy_lines_are_refused() {
    let (_d, path) = temp_path("mixed.jsonl");
    let spec = spec("BTC", Interval::H1);
    let record = Record::new(
        &spec,
        &prov(),
        vec![Row::Bar(bar(1000))],
        "2026-12-12T00:00:00Z",
    )
    .unwrap();
    let body = format!(
        "{}\n{{\"t\":2000,\"o\":1.0,\"h\":2.0,\"l\":0.5,\"c\":1.5,\"v\":1.0}}\n",
        serde_json::to_string(&record).unwrap()
    );
    std::fs::write(&path, body).unwrap();
    assert!(matches!(
        read_series(&path),
        Err(Error::MixedFormats { line: 2 })
    ));
}

#[test]
fn append_refuses_a_legacy_file_and_another_series() {
    let (_d, path) = temp_path("legacy_append.jsonl");
    std::fs::write(
        &path,
        "{\"t\":1000,\"o\":1.0,\"h\":2.0,\"l\":0.5,\"c\":1.5,\"v\":1.0}\n",
    )
    .unwrap();
    let rows = [Row::Bar(bar(2000))];
    assert!(matches!(
        append_with(
            &path,
            &spec("BTC", Interval::H1),
            &prov(),
            &rows,
            "2026-12-12T00:00:00Z"
        ),
        Err(Error::MixedFormats { .. })
    ));

    let (_d2, path2) = temp_path("series.jsonl");
    append_with(
        &path2,
        &spec("BTC", Interval::H1),
        &prov(),
        &rows,
        "2026-12-12T00:00:00Z",
    )
    .unwrap();
    let more = [Row::Bar(bar(3000))];
    assert!(matches!(
        append_with(
            &path2,
            &spec("ETH", Interval::H1),
            &prov(),
            &more,
            "2026-12-12T00:00:01Z"
        ),
        Err(Error::KindMismatch { .. })
    ));
}

#[test]
fn append_refuses_empty_batches_and_tick_rows_in_bar_series() {
    let (_d, path) = temp_path("empty_batch.jsonl");
    let empty: [Row; 0] = [];
    assert!(matches!(
        append_with(
            &path,
            &spec("BTC", Interval::H1),
            &prov(),
            &empty,
            "2026-12-12T00:00:00Z"
        ),
        Err(Error::EmptyBatch)
    ));
    let tick = [Row::Tick(Tick::new(1000, 10.0, 1.0, Side::Buy).unwrap())];
    assert!(matches!(
        append_with(
            &path,
            &spec("BTC", Interval::H1),
            &prov(),
            &tick,
            "2026-12-12T00:00:00Z"
        ),
        Err(Error::RowTypeMismatch {
            interval: Interval::H1,
            ..
        })
    ));
}

#[test]
fn same_millisecond_ticks_are_refused_by_the_strict_contract() {
    // Real trade tapes carry several fills per millisecond; the format's
    // contract is strictly increasing, so those tapes fail validation and
    // are reported (not silently accepted) - see README "Adoption".
    let (_d, path) = temp_path("same_ms.jsonl");
    std::fs::write(
        &path,
        "{\"px\":10.0,\"side\":\"B\",\"sz\":1.0,\"time\":1000}\n\
         {\"px\":10.0,\"side\":\"A\",\"sz\":2.0,\"time\":1000}\n",
    )
    .unwrap();
    assert!(matches!(
        read_series(&path),
        Err(Error::DuplicateTimestamp { ts_ms: 1000 })
    ));
}

#[test]
fn empty_rows_record_and_bad_symbols_are_refused() {
    let spec = spec("BTC", Interval::H1);
    assert!(matches!(
        Record::new(&spec, &prov(), Vec::new(), "2026-12-12T00:00:00Z"),
        Err(Error::EmptyBatch)
    ));
    assert!(matches!(
        SeriesSpec::new("", Interval::H1),
        Err(Error::EmptySymbol)
    ));
    assert!(matches!(
        SeriesSpec::new("BTC.USDT", Interval::H1),
        Err(Error::SymbolContainsSeparator)
    ));
    assert!(matches!(Provenance::new("", 0), Err(Error::EmptySource)));
    assert!(matches!(
        Provenance::new("x", -1),
        Err(Error::NegativeFetchTime)
    ));
}

#[test]
fn rfc3339_range_is_documented_and_bounded() {
    assert_eq!(
        bar_store_kit::rfc3339_from_unix_ms(0).unwrap(),
        "1970-01-01T00:00:00Z"
    );
    // 9999-12-31T23:59:59Z is the last representable second
    assert!(bar_store_kit::rfc3339_from_unix_ms(253_402_300_799_000).is_some());
    assert!(bar_store_kit::rfc3339_from_unix_ms(253_402_300_800_000).is_none()); // year 10000
    assert!(bar_store_kit::rfc3339_from_unix_ms(-1).is_none());
}

#[test]
fn envelope_is_estate_data_v1_shape() {
    let spec = spec("BTC", Interval::H1);
    let record = Record::new(
        &spec,
        &prov(),
        vec![Row::Bar(bar(1000))],
        "2026-12-12T00:00:00Z",
    )
    .unwrap();
    let value: serde_json::Value = serde_json::to_value(&record).unwrap();
    assert_eq!(value["fmt"], "estate.data");
    assert_eq!(value["ver"], 1);
    assert_eq!(value["kind"], "bar-store.BTC.1h");
    assert_eq!(value["data"]["symbol"], "BTC");
    assert_eq!(value["data"]["interval"], "1h");
    assert_eq!(value["data"]["provenance"]["source"], "test");
    assert_eq!(value["data"]["rows"][0]["ts_ms"], 1000);
}

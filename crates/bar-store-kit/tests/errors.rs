//! Error-surface coverage: every typed refusal has a Display message and
//! the documented `source()` chaining, and the store's less-travelled
//! branches (enveloped tick series, append-to-empty, invalid envelope
//! fields) are exercised.

#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bar_store_kit::{
    append, append_with, read_bars, read_series, read_ticks, Bar, Error, Interval, Provenance,
    Record, Row, RowError, SeriesSpec, Side, Tick,
};
use std::path::PathBuf;
use std::str::FromStr;

fn temp_path(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    (dir, path)
}

fn bar(ts: i64) -> Bar {
    Bar::new(ts, 1.0, 2.0, 0.5, 1.5, 1.0).unwrap()
}

fn tick(ts: i64) -> Tick {
    Tick::new(ts, 10.0, 1.0, Side::Buy).unwrap()
}

fn spec() -> SeriesSpec {
    SeriesSpec::new("BTC", Interval::H1).unwrap()
}

fn prov() -> Provenance {
    Provenance::new("test", 0).unwrap()
}

#[test]
fn every_row_error_displays_and_has_no_source() {
    let cases = [
        RowError::NonFinite { field: "open" },
        RowError::NegativeTimestamp,
        RowError::NegativeVolume,
        RowError::NegativePrice,
        RowError::NegativeSize,
        RowError::HighBelowBody,
        RowError::LowAboveBody,
    ];
    for e in cases {
        assert!(!e.to_string().is_empty());
        assert!(std::error::Error::source(&e).is_none());
    }
}

#[test]
fn every_error_variant_displays_and_chains_the_documented_sources() {
    let json = || serde_json::from_str::<serde_json::Value>("{").unwrap_err();
    let io = || std::io::Error::new(std::io::ErrorKind::Other, "boom");
    let variants = [
        Error::Io(io()),
        Error::Json {
            line: 1,
            source: json(),
        },
        Error::InvalidRow {
            line: 2,
            source: RowError::NegativeVolume,
        },
        Error::NotMonotonic {
            previous: 5,
            found: 4,
        },
        Error::DuplicateTimestamp { ts_ms: 5 },
        Error::EnvelopeFormat {
            line: 1,
            found: "other".into(),
        },
        Error::InvalidVersion { line: 1, ver: 0 },
        Error::VersionTooNew {
            line: 1,
            ver: 2,
            known: 1,
        },
        Error::KindMismatch {
            line: 1,
            expected: "a".into(),
            found: "b".into(),
        },
        Error::MixedFormats { line: 1 },
        Error::RowTypeMismatch {
            line: 1,
            interval: Interval::H1,
        },
        Error::EmptyBatch,
        Error::EmptySymbol,
        Error::SymbolContainsSeparator,
        Error::InvalidSymbolChar,
        Error::EmptySource,
        Error::NegativeFetchTime,
        Error::EmptyUpdatedAt,
        Error::UnknownInterval("2h".into()),
        Error::NotBars,
        Error::NotTicks,
        Error::MixedRowTypes { line: 3 },
        Error::Clock,
    ];
    for e in variants {
        assert!(!e.to_string().is_empty(), "{e:?}");
        let chained = matches!(
            e,
            Error::Io(_) | Error::Json { .. } | Error::InvalidRow { .. }
        );
        assert_eq!(std::error::Error::source(&e).is_some(), chained, "{e:?}");
    }
}

#[test]
fn enveloped_tick_series_reads_ticks_and_refuses_bars() {
    let (_d, path) = temp_path("ticks.jsonl");
    let spec = SeriesSpec::new("BTC", Interval::Tick).unwrap();
    let rows = [Row::Tick(tick(1000)), Row::Tick(tick(2000))];
    append_with(&path, &spec, &prov(), &rows, "2026-12-12T00:00:00Z").unwrap();
    assert_eq!(read_ticks(&path).unwrap(), vec![tick(1000), tick(2000)]);
    assert!(matches!(read_bars(&path), Err(Error::NotBars)));
    // a bar row in a tick series is a type error on read
    let record = Record {
        fmt: "estate.data".into(),
        ver: 1,
        kind: spec.kind(),
        updated_at: "2026-12-12T00:00:00Z".into(),
        data: bar_store_kit::SeriesEnvelope {
            symbol: "BTC".into(),
            interval: Interval::Tick,
            provenance: prov(),
            rows: vec![Row::Bar(bar(3000))],
        },
    };
    std::fs::write(
        &path,
        format!("{}\n", serde_json::to_string(&record).unwrap()),
    )
    .unwrap();
    assert!(matches!(
        read_series(&path),
        Err(Error::RowTypeMismatch {
            interval: Interval::Tick,
            ..
        })
    ));
}

#[test]
fn append_creates_empty_file_and_stamps_now() {
    let (_d, path) = temp_path("now.jsonl");
    std::fs::write(&path, "").unwrap();
    append(&path, &spec(), &prov(), &[Row::Bar(bar(1000))]).unwrap();
    append(&path, &spec(), &prov(), &[Row::Bar(bar(2000))]).unwrap();
    let series = read_series(&path).unwrap();
    assert_eq!(series.rows.len(), 2);
    assert_eq!(series.provenance.len(), 2);
    // the writer stamped a real RFC 3339 updated_at
    let first = std::fs::read_to_string(&path).unwrap();
    let value: serde_json::Value = serde_json::from_str(first.lines().next().unwrap()).unwrap();
    assert!(value["updated_at"].as_str().unwrap().ends_with('Z'));
}

#[test]
fn envelope_field_refusals() {
    let (_d, path) = temp_path("fields.jsonl");
    // fmt present but not estate.data
    std::fs::write(&path, "{\"fmt\":\"other\",\"ver\":1}\n").unwrap();
    assert!(matches!(
        read_series(&path),
        Err(Error::EnvelopeFormat { line: 1, .. })
    ));

    // ver 0 is unusable
    let record = Record::new(
        &spec(),
        &prov(),
        vec![Row::Bar(bar(1))],
        "2026-12-12T00:00:00Z",
    )
    .unwrap();
    let mut value = serde_json::to_value(&record).unwrap();
    value["ver"] = serde_json::json!(0);
    std::fs::write(&path, format!("{value}\n")).unwrap();
    assert!(matches!(
        read_series(&path),
        Err(Error::InvalidVersion { line: 1, ver: 0 })
    ));

    // invalid JSON
    std::fs::write(&path, "{not json\n").unwrap();
    assert!(matches!(
        read_series(&path),
        Err(Error::Json { line: 1, .. })
    ));

    // a row that fails the value contract on read
    std::fs::write(
        &path,
        "{\"t\":1,\"o\":1.0,\"h\":2.0,\"l\":0.5,\"c\":1.5,\"v\":-1.0}\n",
    )
    .unwrap();
    assert!(matches!(
        read_series(&path),
        Err(Error::InvalidRow {
            line: 1,
            source: RowError::NegativeVolume
        })
    ));

    // legacy bar then tick: mixed row types
    std::fs::write(
        &path,
        "{\"t\":1,\"o\":1.0,\"h\":2.0,\"l\":0.5,\"c\":1.5,\"v\":1.0}\n\
         {\"px\":1.0,\"side\":\"B\",\"sz\":1.0,\"time\":2}\n",
    )
    .unwrap();
    assert!(matches!(
        read_series(&path),
        Err(Error::MixedRowTypes { line: 2 })
    ));
}

#[test]
fn constructor_refusals() {
    assert!(matches!(
        Record::new(&spec(), &prov(), vec![Row::Bar(bar(1))], ""),
        Err(Error::EmptyUpdatedAt)
    ));
    let bad_prov = Provenance {
        source: String::new(),
        fetched_at_ms: 0,
    };
    assert!(matches!(
        Record::new(
            &spec(),
            &bad_prov,
            vec![Row::Bar(bar(1))],
            "2026-12-12T00:00:00Z"
        ),
        Err(Error::EmptySource)
    ));
    let bad_prov = Provenance {
        source: "x".into(),
        fetched_at_ms: -1,
    };
    assert!(matches!(
        Record::new(
            &spec(),
            &bad_prov,
            vec![Row::Bar(bar(1))],
            "2026-12-12T00:00:00Z"
        ),
        Err(Error::NegativeFetchTime)
    ));
    assert!(matches!(
        SeriesSpec::new("A\nB", Interval::H1),
        Err(Error::InvalidSymbolChar)
    ));
    assert!(matches!(
        Interval::from_str("2h"),
        Err(Error::UnknownInterval(s)) if s == "2h"
    ));
    assert_eq!(Interval::H1.to_string(), "1h");
}

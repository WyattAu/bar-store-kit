//! Replay: one snapshot, two studies, byte-identical output.
//!
//! The adoption proof of Q1-5: a snapshot taken once is the immutable
//! input, and the same study re-run from it (library and CLI) produces
//! identical bytes.

#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use bar_store_kit::{
    append_with, check_reader, load, read_bars, snapshot_at, Bar, Interval, Provenance,
    QualityConfig, Row, SeriesSpec, SnapshotReader,
};

const STAMP: &str = "2026-12-12T00:00:00Z";

fn family(dir: &Path) {
    for (index, coin) in ["AAA", "BBB", "CCC"].iter().enumerate() {
        let spec = SeriesSpec::new(*coin, Interval::H1).unwrap();
        let provenance = Provenance::new("replay-fixture", 1_700_000_000_000).unwrap();
        let rows: Vec<Row> = (0..120i64)
            .map(|i| {
                let drift = f64::from(
                    u32::try_from((i * 37 + i64::try_from(index).unwrap() * 11) % 23).unwrap(),
                );
                let close = 100.0 + drift;
                Row::Bar(
                    Bar::new(
                        i * 3_600_000,
                        close - 1.0,
                        close + 2.0,
                        close - 2.0,
                        close,
                        10.0 + f64::from(u32::try_from(i).unwrap()),
                    )
                    .unwrap(),
                )
            })
            .collect();
        append_with(
            &dir.join(format!("{coin}.1h.jsonl")),
            &spec,
            &provenance,
            &rows,
            STAMP,
        )
        .unwrap();
    }
}

fn config() -> QualityConfig {
    QualityConfig {
        nominal_ms: Some(3_600_000),
        now_ms: 1_800_000_000_000,
        stale_after_ms: i64::MAX,
        ..QualityConfig::default()
    }
}

/// The study: the quality gate over every snapshot file plus the mean
/// close of each tape, rendered deterministically.
fn study(reader: &SnapshotReader) -> Vec<u8> {
    let mut out = String::new();
    for entry in reader.entries() {
        let findings = check_reader(
            std::io::BufReader::new(reader.open(&entry.path).unwrap()),
            entry.path.clone(),
            &config(),
        );
        let path = reader.path(&entry.path).unwrap();
        let bars = read_bars(&path).unwrap();
        let mean = bars.iter().map(|bar| bar.close).sum::<f64>()
            / f64::from(u32::try_from(bars.len()).unwrap());
        let _ = writeln!(
            out,
            "{} rows={} verdict={:?} mean={mean:.6}",
            entry.path, findings.rows, findings.verdict
        );
    }
    out.into_bytes()
}

fn cli_study(dir: &Path, entries: &[bar_store_kit::FileEntry]) -> Vec<u8> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_bar-quality"));
    for entry in entries {
        command.arg(dir.join(&entry.path));
    }
    command.args(["--interval", "1h", "--now-ms", "1800000000000"]);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn replay_from_one_snapshot_is_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    family(dir.path());
    let manifests = tempfile::tempdir().unwrap();
    let manifest_path = manifests.path().join("snapshot.json");
    let manifest = snapshot_at(dir.path(), &manifest_path, STAMP).unwrap();

    // Library study: two independent loads of the same snapshot.
    let first = study(&load(dir.path(), &manifest).unwrap());
    let second = study(&load(dir.path(), &manifest).unwrap());
    assert_eq!(first, second);

    // CLI study over the snapshot directory, twice.
    let cli_first = cli_study(dir.path(), manifest.files());
    let cli_second = cli_study(dir.path(), manifest.files());
    assert_eq!(cli_first, cli_second);

    // Taking the snapshot again yields the identical manifest bytes.
    let again_path = manifests.path().join("again.json");
    let again = snapshot_at(dir.path(), &again_path, STAMP).unwrap();
    assert_eq!(manifest, again);
    assert_eq!(
        std::fs::read(&manifest_path).unwrap(),
        std::fs::read(&again_path).unwrap()
    );

    // A mutated input no longer loads: replay is refused, not silently
    // different.
    std::fs::write(dir.path().join("AAA.1h.jsonl"), b"mutated").unwrap();
    assert!(load(dir.path(), &manifest).is_err());
}

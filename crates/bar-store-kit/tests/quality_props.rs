//! Quality-gate property ladder: a clean tape is quiet, each crafted
//! corruption fires exactly its check, and hostile bytes never panic.

#![forbid(unsafe_code)]
// Tests assert with panic-backed macros; the lib target keeps every deny.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bar_store_kit::{check_path, check_reader, QualityConfig, Verdict};
use proptest::prelude::*;

fn config(now_ms: i64) -> QualityConfig {
    QualityConfig {
        nominal_ms: Some(1_000),
        now_ms,
        stale_after_ms: 60_000,
        jump_window: 64,
        ..QualityConfig::default()
    }
}

fn bar_line(ts: i64, close: f64) -> String {
    format!(
        r#"{{"ts_ms":{ts},"open":{close},"high":{close},"low":{close},"close":{close},"volume":1.0}}"#
    )
}

fn tape(lines: &[String]) -> Vec<u8> {
    let mut body = String::new();
    for line in lines {
        body.push_str(line);
        body.push('\n');
    }
    body.into_bytes()
}

fn clean_tape(count: usize, spacing: i64) -> Vec<String> {
    (0..count)
        .map(|i| bar_line(i64::try_from(i).unwrap() * spacing, 100.0))
        .collect()
}

#[test]
fn check_path_reads_a_file_and_refuses_a_missing_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tape.jsonl");
    std::fs::write(&path, tape(&clean_tape(3, 1_000))).unwrap();
    let findings = check_path(&path, &config(3_000)).unwrap();
    assert_eq!(findings.rows, 3);
    assert!(findings.path.ends_with("tape.jsonl"));
    assert!(check_path(std::path::Path::new("/nonexistent/q"), &config(0)).is_err());
}

proptest! {
    /// A clean synthetic tape yields zero findings (and a healthy verdict).    #[test]
    fn clean_tape_yields_zero_findings(count in 1usize..200, spacing in 1i64..=1_000) {
        let lines = clean_tape(count, spacing);
        let newest = i64::try_from(count - 1).unwrap() * spacing;
        let findings = check_reader(tape(&lines).as_slice(), "clean".to_owned(), &config(newest + 1));
        prop_assert_eq!(findings.rows, u64::try_from(count).unwrap());
        prop_assert_eq!(findings.parse.unparsable, 0);
        prop_assert_eq!(findings.monotonic.reversals, 0);
        prop_assert_eq!(findings.duplicates.duplicate_ts, 0);
        prop_assert_eq!(findings.duplicates.duplicate_rows, 0);
        prop_assert_eq!(findings.gaps.gaps, 0);
        prop_assert_eq!(findings.outliers.jumps, 0);
        prop_assert_eq!(findings.schema.high_below_body, 0);
        prop_assert!(!findings.staleness.stale);
        prop_assert_eq!(findings.verdict, Verdict::Healthy);
    }

    /// Injecting a duplicate timestamp fires C3 (and only C3).
    #[test]
    fn duplicate_timestamp_fires_c3(at in 0usize..50) {
        let mut lines = clean_tape(100, 1_000);
        let ts = i64::try_from(at).unwrap() * 1_000;
        lines.insert(at + 1, bar_line(ts, 100.0));
        let findings = check_reader(tape(&lines).as_slice(), "dup".to_owned(), &config(100_000));
        prop_assert_eq!(findings.duplicates.duplicate_ts, 1);
        prop_assert_eq!(findings.monotonic.reversals, 0);
    }

    /// Injecting a reversal fires C2 (and only C2).
    #[test]
    fn reversal_fires_c2(at in 1usize..50) {
        let mut lines = clean_tape(100, 1_000);
        let ts = i64::try_from(at).unwrap() * 1_000 - 500;
        lines.insert(at + 1, bar_line(ts, 100.0));
        let findings = check_reader(tape(&lines).as_slice(), "rev".to_owned(), &config(100_000));
        prop_assert_eq!(findings.monotonic.reversals, 1);
        prop_assert_eq!(findings.duplicates.duplicate_ts, 0);
    }

    /// A hole wider than `gap_multiple` nominal intervals fires C4.
    #[test]
    fn gap_fires_c4(multiple in 11i64..=100) {
        let lines = vec![bar_line(0, 100.0), bar_line(multiple * 1_000, 100.0)];
        let findings = check_reader(tape(&lines).as_slice(), "gap".to_owned(), &config(100_000));
        prop_assert_eq!(findings.gaps.gaps, 1);
        prop_assert_eq!(findings.gaps.largest.len(), 1);
        prop_assert_eq!(findings.gaps.largest[0].delta_ms, multiple * 1_000);
    }

    /// A stale tail is flagged when now is past the threshold.
    #[test]
    fn stale_tail_fires_c5(extra in 1i64..=1_000_000) {
        let lines = vec![bar_line(0, 100.0)];
        let findings = check_reader(
            tape(&lines).as_slice(),
            "stale".to_owned(),
            &config(86_400_000 + extra),
        );
        prop_assert!(findings.staleness.stale);
    }

    /// Hostile bytes never panic: line count bounds row count.
    #[test]
    fn hostile_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..=500)) {
        let findings = check_reader(bytes.as_slice(), "hostile".to_owned(), &config(0));
        prop_assert!(findings.parse.lines >= findings.parse.parsed);
        prop_assert!(findings.rows <= findings.parse.lines);
    }

    /// A schema violation is reported per row, not rejected: the row
    /// still counts and C7 fires.
    #[test]
    fn schema_violation_is_reported(high in 0.0f64..1.0, close in 2.0f64..10.0) {
        let line = format!(
            r#"{{"ts_ms":0,"open":{close},"high":{high},"low":0.5,"close":{close},"volume":1.0}}"#
        );
        let findings = check_reader(tape(&[line]).as_slice(), "schema".to_owned(), &config(0));
        prop_assert_eq!(findings.rows, 1);
        prop_assert_eq!(findings.schema.high_below_body, 1);
        prop_assert_eq!(findings.verdict, Verdict::Quarantine);
    }
}

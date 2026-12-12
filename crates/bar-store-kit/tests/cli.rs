//! CLI integration: the `bar-quality` binary end to end (table, details,
//! JSON envelope, stdin, exit codes).

#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::Write;
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_bar-quality");

fn run(args: &[&str], stdin: Option<&str>) -> Output {
    let mut command = Command::new(BIN);
    command.args(args);
    command.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    if let Some(body) = stdin {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
    }
    child.wait_with_output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn write_tape(name: &str, body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, body).unwrap();
    (dir, path)
}

fn bar(ts: i64, close: f64) -> String {
    format!(
        r#"{{"ts_ms":{ts},"open":{close},"high":{close},"low":{close},"close":{close},"volume":1.0}}"#
    )
}

#[test]
fn healthy_file_prints_table_and_exits_zero() {
    let body = format!("{}\n{}\n", bar(0, 100.0), bar(1_000, 100.0));
    let (_dir, path) = write_tape("clean.jsonl", &body);
    let output = run(
        &[
            path.to_str().unwrap(),
            "--interval",
            "1s",
            "--now-ms",
            "2000",
        ],
        None,
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let out = stdout(&output);
    assert!(out.contains("HEALTHY"), "{out}");
    assert!(out.contains("C1"), "{out}");
}

#[test]
fn quarantine_exits_one_and_prints_every_detail() {
    let body = [
        bar(0, 100.0),
        bar(0, 100.0),  // C3 duplicate
        bar(-1, 100.0), // C2 reversal + C7 negative ts
        r#"{"ts_ms":50000,"open":2.0,"high":1.0,"low":2.5,"close":1.5,"volume":1.0}"#.to_owned(), // C4 gap + C7
        r#"{"ts_ms":51000,"px":0.0,"sz":-1.0,"side":"B"}"#.to_owned(), // C6
        "{not json".to_owned(),                                        // C1
    ]
    .join("\n")
        + "\n";
    let (_dir, path) = write_tape("bad.jsonl", &body);
    let output = run(&[path.to_str().unwrap(), "--interval", "1s"], None);
    assert_eq!(output.status.code(), Some(1));
    let out = stdout(&output);
    for needle in [
        "QUARANTINE",
        "C1 line",
        "C2 line",
        "C3 line",
        "C4 gap",
        "C6 line",
        "C7 line",
    ] {
        assert!(out.contains(needle), "missing {needle} in {out}");
    }
}

#[test]
fn json_report_is_written_in_the_estate_envelope() {
    let body = format!("{}\n", bar(0, 100.0));
    let (dir, path) = write_tape("clean.jsonl", &body);
    let json = dir.path().join("report.json");
    let output = run(
        &[
            path.to_str().unwrap(),
            "--interval",
            "1s",
            "--stale-after",
            "24h",
            "--gap-multiple",
            "5",
            "--sigma",
            "6",
            "--now-ms",
            "1000",
            "--json",
            json.to_str().unwrap(),
        ],
        None,
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let text = std::fs::read_to_string(&json).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["fmt"], "estate.data");
    assert_eq!(value["ver"], 1);
    assert_eq!(value["kind"], "bar-quality.report");
    assert_eq!(value["data"]["config"]["gap_multiple"], 5);
    assert_eq!(value["data"]["config"]["sigma_mult"], 6.0);
    assert_eq!(value["data"]["files"][0]["rows"], 1);
}

#[test]
fn stdin_path_reads_the_pipe() {
    let body = format!("{}\n", bar(0, 100.0));
    let output = run(&["-", "--interval", "1s", "--now-ms", "1000"], Some(&body));
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("<stdin>"));
}

#[test]
fn help_exits_zero() {
    let output = run(&["--help"], None);
    assert!(output.status.success());
    assert!(stdout(&output).contains("usage: bar-quality"));
}

#[test]
fn usage_errors_exit_two() {
    let (_dir, path) = write_tape("clean.jsonl", &format!("{}\n", bar(0, 100.0)));
    let path = path.to_str().unwrap();
    let cases: Vec<Vec<&str>> = vec![
        vec![],
        vec![path, "--bogus"],
        vec![path, "--interval"],
        vec![path, "--interval", "2h"],
        vec![path, "--stale-after", "soon"],
        vec![path, "--now-ms", "later"],
        vec![path, "--gap-multiple", "x"],
        vec![path, "--sigma", "x"],
        vec!["/nonexistent/tape.jsonl"],
    ];
    for args in cases {
        let output = run(&args, None);
        assert_eq!(output.status.code(), Some(2), "args {args:?}");
        assert!(stderr(&output).contains("bar-quality:"), "args {args:?}");
    }
}

#[test]
fn stdin_twice_is_refused() {
    let output = run(&["-", "-"], Some(""));
    assert_eq!(output.status.code(), Some(2));
}

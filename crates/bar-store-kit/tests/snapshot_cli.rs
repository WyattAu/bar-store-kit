//! `bar-snapshot` CLI: take and verify end to end, mutation refusal,
//! exit codes.

#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_bar-snapshot");

fn run(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn family() -> (tempfile::TempDir, tempfile::TempDir) {
    let data = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(data.path().join("hl")).unwrap();
    std::fs::write(data.path().join("hl/candles-1h-AAA.jsonl"), b"aaa\n").unwrap();
    std::fs::write(data.path().join("hl/candles-1h-BBB.jsonl"), b"bbb\n").unwrap();
    let out = tempfile::tempdir().unwrap();
    (data, out)
}

#[test]
fn take_then_verify_is_green() {
    let (data, out) = family();
    let manifest = out.path().join("snapshot.json");
    let take = run(&[
        "take",
        data.path().to_str().unwrap(),
        manifest.to_str().unwrap(),
    ]);
    assert!(take.status.success(), "{}", stderr(&take));
    assert!(stdout(&take).contains("2 files"), "{}", stdout(&take));

    let verify = run(&[
        "verify",
        data.path().to_str().unwrap(),
        manifest.to_str().unwrap(),
    ]);
    assert!(verify.status.success(), "{}", stderr(&verify));
    assert!(
        stdout(&verify).contains("verified: 2 files"),
        "{}",
        stdout(&verify)
    );
}

#[test]
fn mutation_exits_one_and_names_the_file() {
    let (data, out) = family();
    let manifest = out.path().join("snapshot.json");
    assert!(run(&[
        "take",
        data.path().to_str().unwrap(),
        manifest.to_str().unwrap()
    ])
    .status
    .success());
    // Same length, different bytes: the hash class, not the size class.
    std::fs::write(data.path().join("hl/candles-1h-AAA.jsonl"), b"bbb\n").unwrap();
    let verify = run(&[
        "verify",
        data.path().to_str().unwrap(),
        manifest.to_str().unwrap(),
    ]);
    assert_eq!(verify.status.code(), Some(1));
    let message = stderr(&verify);
    assert!(message.contains("modified"), "{message}");
    assert!(message.contains("hl/candles-1h-AAA.jsonl"), "{message}");
}

#[test]
fn tampered_manifest_exits_one() {
    let (data, out) = family();
    let manifest = out.path().join("snapshot.json");
    assert!(run(&[
        "take",
        data.path().to_str().unwrap(),
        manifest.to_str().unwrap()
    ])
    .status
    .success());
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    value["data"]["files"][0]["hash"] =
        serde_json::json!("0000000000000000000000000000000000000000000000000000000000000000");
    std::fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
    let verify = run(&[
        "verify",
        data.path().to_str().unwrap(),
        manifest.to_str().unwrap(),
    ]);
    assert_eq!(verify.status.code(), Some(1));
    assert!(
        stderr(&verify).contains("manifest tampered"),
        "{}",
        stderr(&verify)
    );
}

#[test]
fn usage_errors_exit_two() {
    assert_eq!(run(&[]).status.code(), Some(2));
    assert_eq!(run(&["take"]).status.code(), Some(2));
    assert_eq!(run(&["frobnicate", "a", "b"]).status.code(), Some(2));
    assert_eq!(run(&["take", "a", "b", "extra"]).status.code(), Some(2));
}

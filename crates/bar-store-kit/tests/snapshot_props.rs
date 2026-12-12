//! Snapshot property ladder: a taken snapshot verifies, every mutation
//! class is refused with the first offender named, and hostile manifest
//! bytes never panic.

#![forbid(unsafe_code)]
// Tests assert with panic-backed macros; the lib target keeps every deny.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use bar_store_kit::{load, snapshot_at, verify, Error, Manifest, Mutation, SnapshotReader};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::path::Path;

const STAMP: &str = "2026-12-12T00:00:00Z";

fn file_name() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-z][a-z0-9]{0,5}\\.jsonl",
        "d[0-9]/[a-z][a-z0-9]{0,5}\\.jsonl",
    ]
}

fn tree() -> impl Strategy<Value = BTreeMap<String, Vec<u8>>> {
    proptest::collection::btree_map(
        file_name(),
        proptest::collection::vec(any::<u8>(), 0..48),
        1..=5,
    )
}

fn write_tree(root: &Path, files: &BTreeMap<String, Vec<u8>>) {
    for (name, body) in files {
        let path = root.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, body).unwrap();
    }
}

fn take(dir: &Path, manifest: &Path) -> Manifest {
    snapshot_at(dir, manifest, STAMP).unwrap()
}

fn refusal(result: Result<impl std::fmt::Debug, Error>) -> (Mutation, String) {
    match result {
        Err(Error::Snapshot { class, path, .. }) => (class, path),
        Err(other) => panic!("unexpected error {other}"),
        Ok(value) => panic!("expected a refusal, got {value:?}"),
    }
}

proptest! {
    #[test]
    fn snapshot_roundtrips_and_repeats(files in tree()) {
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), &files);
        let out = tempfile::tempdir().unwrap();
        let first = take(dir.path(), &out.path().join("m1.json"));
        let second = take(dir.path(), &out.path().join("m2.json"));
        prop_assert_eq!(&first, &second);
        prop_assert_eq!(
            std::fs::read(out.path().join("m1.json")).unwrap(),
            std::fs::read(out.path().join("m2.json")).unwrap()
        );
        let verified = verify(dir.path(), &first).unwrap();
        prop_assert_eq!(verified.files, files.len());
        prop_assert_eq!(verified.bytes, files.values().map(|b| b.len() as u64).sum::<u64>());
        let reader = load(dir.path(), &first).unwrap();
        prop_assert_eq!(reader.entries().len(), files.len());
    }

    #[test]
    fn edited_bytes_are_refused(files in tree(), index in 0usize..5, byte in any::<u8>()) {
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), &files);
        let out = tempfile::tempdir().unwrap();
        let manifest = take(dir.path(), &out.path().join("m.json"));
        let victim = manifest.files()[index % manifest.files().len()].path.clone();
        let path = dir.path().join(&victim);
        let mut body = std::fs::read(&path).unwrap();
        body.push(byte);
        std::fs::write(&path, body).unwrap();
        let (class, offender) = refusal(verify(dir.path(), &manifest));
        prop_assert!(matches!(class, Mutation::Resized | Mutation::Modified));
        prop_assert_eq!(offender, victim);
    }

    #[test]
    fn extra_files_are_refused(files in tree(), extra in file_name()) {
        prop_assume!(!files.contains_key(&extra));
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), &files);
        let out = tempfile::tempdir().unwrap();
        let manifest = take(dir.path(), &out.path().join("m.json"));
        let path = dir.path().join(&extra);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, b"extra").unwrap();
        let (class, offender) = refusal(verify(dir.path(), &manifest));
        prop_assert_eq!(class, Mutation::Added);
        prop_assert_eq!(offender, extra);
    }

    #[test]
    fn removed_files_are_refused(files in tree(), index in 0usize..5) {
        let dir = tempfile::tempdir().unwrap();
        write_tree(dir.path(), &files);
        let out = tempfile::tempdir().unwrap();
        let manifest = take(dir.path(), &out.path().join("m.json"));
        let victim = manifest.files()[index % manifest.files().len()].path.clone();
        std::fs::remove_file(dir.path().join(&victim)).unwrap();
        let (class, offender) = refusal(verify(dir.path(), &manifest));
        prop_assert_eq!(class, Mutation::Removed);
        prop_assert_eq!(offender, victim);
    }

    #[test]
    fn hostile_manifest_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let _ = Manifest::from_bytes(&bytes);
    }
}

#[test]
fn manifest_tamper_classes_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("d")).unwrap();
    std::fs::write(dir.path().join("a.jsonl"), b"aaa").unwrap();
    std::fs::write(dir.path().join("d/b.jsonl"), b"bbb").unwrap();
    let out = tempfile::tempdir().unwrap();
    let manifest_path = out.path().join("m.json");
    let manifest = take(dir.path(), &manifest_path);
    let original: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();

    let expect = |value: &serde_json::Value, class: Mutation| {
        let bytes = serde_json::to_vec(value).unwrap();
        match Manifest::from_bytes(&bytes) {
            Err(Error::Snapshot { class: found, .. }) => assert_eq!(found, class),
            other => panic!("expected {class}, got {other:?}"),
        }
    };

    let mut edited_hash = original.clone();
    edited_hash["data"]["files"][0]["hash"] =
        serde_json::json!("0000000000000000000000000000000000000000000000000000000000000000");
    expect(&edited_hash, Mutation::ManifestTampered);

    let mut edited_content = original.clone();
    edited_content["data"]["content_hash"] =
        serde_json::json!("1111111111111111111111111111111111111111111111111111111111111111");
    expect(&edited_content, Mutation::ManifestTampered);

    let mut removed_entry = original.clone();
    removed_entry["data"]["files"].as_array_mut().unwrap().pop();
    expect(&removed_entry, Mutation::ManifestTampered);

    let mut added_entry = original.clone();
    added_entry["data"]["files"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "path": "zzz.jsonl",
            "size": 1,
            "mtime_ms": 0,
            "hash": "2222222222222222222222222222222222222222222222222222222222222222"
        }));
    expect(&added_entry, Mutation::ManifestTampered);

    let mut bad_kind = original.clone();
    bad_kind["kind"] = serde_json::json!("bar-store.BTC.1h");
    expect(&bad_kind, Mutation::ManifestKind);

    let mut duplicate = original.clone();
    let first_entry = duplicate["data"]["files"][0].clone();
    duplicate["data"]["files"]
        .as_array_mut()
        .unwrap()
        .insert(1, first_entry);
    expect(&duplicate, Mutation::DuplicatePath);

    let mut unsorted = original.clone();
    unsorted["data"]["files"].as_array_mut().unwrap().swap(0, 1);
    expect(&unsorted, Mutation::ManifestUnsorted);

    let mut newer = original.clone();
    newer["ver"] = serde_json::json!(2);
    expect(&newer, Mutation::ManifestVersion);

    let mut traversal = original.clone();
    traversal["data"]["files"][0]["path"] = serde_json::json!("../escape.jsonl");
    expect(&traversal, Mutation::UnsafePath);

    let mut absolute = original.clone();
    absolute["data"]["files"][0]["path"] = serde_json::json!("/etc/passwd");
    expect(&absolute, Mutation::UnsafePath);

    // A manifest edited to agree with itself but not with the directory:
    // the entry hash is recomputed and the content hash follows, yet the
    // file on disk still disagrees.
    let mut self_consistent = original.clone();
    let bogus = "3333333333333333333333333333333333333333333333333333333333333333";
    self_consistent["data"]["files"][0]["hash"] = serde_json::json!(bogus);
    let entries: Vec<bar_store_kit::FileEntry> =
        serde_json::from_value(self_consistent["data"]["files"].clone()).unwrap();
    let rebuilt = Manifest::new(entries, STAMP).unwrap();
    let (class, offender) = refusal(verify(dir.path(), &rebuilt));
    assert_eq!(class, Mutation::Modified);
    assert_eq!(offender, "a.jsonl");

    // The untouched manifest still verifies.
    assert!(verify(dir.path(), &manifest).is_ok());
}

#[test]
fn reader_serves_listed_paths_only() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.jsonl"), b"aaa").unwrap();
    let out = tempfile::tempdir().unwrap();
    let manifest = take(dir.path(), &out.path().join("m.json"));
    let reader = load(dir.path(), &manifest).unwrap();
    assert_eq!(reader.read("a.jsonl").unwrap(), b"aaa");
    assert!(reader.path("a.jsonl").is_some());
    assert!(reader.path("b.jsonl").is_none());
    match reader.open("b.jsonl") {
        Err(Error::Snapshot { class, .. }) => assert_eq!(class, Mutation::NotListed),
        other => panic!("expected NotListed, got {other:?}"),
    }
}

#[test]
fn mtime_is_provenance_not_identity() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.jsonl"), b"aaa").unwrap();
    let out = tempfile::tempdir().unwrap();
    let manifest = take(dir.path(), &out.path().join("m.json"));
    let file = std::fs::File::options()
        .write(true)
        .open(dir.path().join("a.jsonl"))
        .unwrap();
    file.set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1))
        .unwrap();
    assert!(verify(dir.path(), &manifest).is_ok());
}

#[test]
fn symlinks_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.jsonl"), b"aaa").unwrap();
    std::os::unix::fs::symlink(dir.path().join("a.jsonl"), dir.path().join("link.jsonl")).unwrap();
    let out = tempfile::tempdir().unwrap();
    match snapshot_at(dir.path(), &out.path().join("m.json"), STAMP) {
        Err(Error::Snapshot { class, .. }) => assert_eq!(class, Mutation::UnsupportedEntry),
        other => panic!("expected UnsupportedEntry, got {other:?}"),
    }
}

#[test]
fn manifest_inside_the_snapshot_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.jsonl"), b"aaa").unwrap();
    match snapshot_at(dir.path(), &dir.path().join("m.json"), STAMP) {
        Err(Error::Snapshot { class, .. }) => assert_eq!(class, Mutation::UnsafePath),
        other => panic!("expected UnsafePath, got {other:?}"),
    }
}

#[test]
fn empty_directory_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    match snapshot_at(dir.path(), &out.path().join("m.json"), STAMP) {
        Err(Error::Snapshot { class, .. }) => assert_eq!(class, Mutation::Empty),
        other => panic!("expected Empty, got {other:?}"),
    }
}

#[test]
fn depth_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let mut deep = dir.path().to_path_buf();
    for level in 0..=bar_store_kit::MAX_DEPTH {
        deep.push(format!("d{level}"));
        std::fs::create_dir_all(&deep).unwrap();
    }
    std::fs::write(deep.join("a.jsonl"), b"aaa").unwrap();
    let out = tempfile::tempdir().unwrap();
    match snapshot_at(dir.path(), &out.path().join("m.json"), STAMP) {
        Err(Error::Snapshot { class, .. }) => assert_eq!(class, Mutation::DepthExceeded),
        other => panic!("expected DepthExceeded, got {other:?}"),
    }
}

#[test]
fn post_load_mutation_is_refused_on_read() {
    // Load verifies once; read re-checks the bytes against the manifest,
    // so a mutation after load cannot be served silently.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.jsonl"), b"aaa").unwrap();
    let out = tempfile::tempdir().unwrap();
    let manifest = take(dir.path(), &out.path().join("m.json"));
    let reader: SnapshotReader = load(dir.path(), &manifest).unwrap();
    std::fs::write(dir.path().join("a.jsonl"), b"mutated").unwrap();
    match reader.read("a.jsonl") {
        Err(Error::Snapshot { class, .. }) => assert_eq!(class, Mutation::Modified),
        other => panic!("expected Modified, got {other:?}"),
    }
    assert!(load(dir.path(), &manifest).is_err());
}

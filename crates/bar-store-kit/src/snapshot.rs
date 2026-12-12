//! Content-addressed snapshots: research inputs are immutable.
//!
//! A snapshot is a manifest over a data directory: every file's relative
//! path, size, mtime and SHA-256, plus a top-level content hash over the
//! sorted `(path, hash)` list. The manifest is an estate.data envelope
//! (`kind = bar-store.snapshot`). [`verify`] recomputes the directory and
//! refuses any disagreement, and [`load`] hands out a reader only after
//! that check (the immutable-input contract).
//!
//! Identity is content: size and hash are compared, mtime is recorded as
//! provenance only (a copy or a `touch` is not a mutation). Symlinks are
//! refused: a link's target can change under the snapshot, and a snapshot
//! must capture bytes.

use std::cmp::Ordering;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::envelope::{FMT, VER};
use crate::error::Error;
use crate::hash::{hex, sha256, Sha256};
use crate::time::now_rfc3339;

/// The envelope kind of a snapshot manifest.
pub const SNAPSHOT_KIND: &str = "bar-store.snapshot";
/// The deepest directory level walked below the snapshot root.
pub const MAX_DEPTH: usize = 8;
/// The hex length of a SHA-256 digest.
pub const HASH_HEX: usize = 64;

/// What a snapshot comparison found (the structured refusal classes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mutation {
    /// The file's bytes changed (hash mismatch).
    Modified,
    /// The file's size changed.
    Resized,
    /// A file present in the directory is absent from the manifest.
    Added,
    /// A file listed in the manifest is absent from the directory.
    Removed,
    /// The manifest's content hash does not match its own entries.
    ManifestTampered,
    /// The manifest kind is not [`SNAPSHOT_KIND`].
    ManifestKind,
    /// The manifest envelope version is newer than this reader knows.
    ManifestVersion,
    /// A manifest entry hash is not 64 lowercase hex characters.
    ManifestHash,
    /// Manifest entries are not strictly sorted by path.
    ManifestUnsorted,
    /// Two manifest entries share a path.
    DuplicatePath,
    /// A manifest path is absolute or contains `.`/`..` components.
    UnsafePath,
    /// The snapshot root is not a directory.
    NotADirectory,
    /// The directory tree is deeper than [`MAX_DEPTH`].
    DepthExceeded,
    /// A path is not valid UTF-8 and cannot be represented in the manifest.
    NonUtf8Path,
    /// A directory entry is a symlink or a special file.
    UnsupportedEntry,
    /// The directory holds no files.
    Empty,
    /// A reader was asked for a path that the manifest does not list.
    NotListed,
}

impl core::fmt::Display for Mutation {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let text = match self {
            Self::Modified => "modified",
            Self::Resized => "resized",
            Self::Added => "added",
            Self::Removed => "removed",
            Self::ManifestTampered => "manifest tampered",
            Self::ManifestKind => "manifest kind",
            Self::ManifestVersion => "manifest version",
            Self::ManifestHash => "manifest hash",
            Self::ManifestUnsorted => "manifest unsorted",
            Self::DuplicatePath => "duplicate path",
            Self::UnsafePath => "unsafe path",
            Self::NotADirectory => "not a directory",
            Self::DepthExceeded => "depth exceeded",
            Self::NonUtf8Path => "non-UTF-8 path",
            Self::UnsupportedEntry => "unsupported entry",
            Self::Empty => "empty snapshot",
            Self::NotListed => "not listed",
        };
        f.write_str(text)
    }
}

/// One hashed file in a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    /// Relative path with `/` separators (never absolute, no `..`).
    pub path: String,
    /// Size in bytes.
    pub size: u64,
    /// Modification time, milliseconds since the Unix epoch (provenance
    /// only: never part of the snapshot identity).
    pub mtime_ms: i64,
    /// SHA-256 of the whole file, lowercase hex.
    pub hash: String,
}

/// The manifest payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotData {
    /// The hashed files, strictly sorted by path.
    pub files: Vec<FileEntry>,
    /// SHA-256 over the sorted `(path, hash)` list, lowercase hex.
    pub content_hash: String,
}

/// A snapshot manifest: one estate.data envelope record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Always [`FMT`].
    #[serde(rename = "fmt")]
    pub fmt: String,
    /// Envelope version; this reader knows [`VER`].
    pub ver: u32,
    /// Always [`SNAPSHOT_KIND`].
    pub kind: String,
    /// RFC 3339 UTC write time.
    pub updated_at: String,
    /// The hashed file list and its content hash.
    pub data: SnapshotData,
}

/// What a successful [`verify`] established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    /// Number of files checked.
    pub files: usize,
    /// Total bytes checked.
    pub bytes: u64,
    /// The manifest content hash that was confirmed.
    pub content_hash: String,
}

/// A verified snapshot directory: the only way to read snapshot data.
#[derive(Debug, Clone)]
pub struct SnapshotReader {
    dir: PathBuf,
    manifest: Manifest,
    verified: Verified,
}

impl Manifest {
    /// Build a manifest from entries, sorting them and computing the
    /// content hash.
    ///
    /// # Errors
    ///
    /// [`Error::Snapshot`] with [`Mutation::DuplicatePath`] when two
    /// entries share a path, or any [`Manifest::validate`] refusal.
    pub fn new(mut files: Vec<FileEntry>, updated_at: &str) -> Result<Self, Error> {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        for pair in files.windows(2) {
            if let [left, right] = pair {
                if left.path == right.path {
                    return Err(Error::Snapshot {
                        path: left.path.clone(),
                        class: Mutation::DuplicatePath,
                        expected: None,
                        found: None,
                    });
                }
            }
        }
        let content_hash = content_hash(&files);
        let manifest = Self {
            fmt: FMT.to_owned(),
            ver: VER,
            kind: SNAPSHOT_KIND.to_owned(),
            updated_at: updated_at.to_owned(),
            data: SnapshotData {
                files,
                content_hash,
            },
        };
        manifest.validate()?;
        Ok(manifest)
    }

    /// Parse and fully validate manifest bytes.
    ///
    /// # Errors
    ///
    /// [`Error::ManifestParse`] for bytes that are not a snapshot
    /// manifest document, and any [`Manifest::validate`] refusal.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let manifest: Self =
            serde_json::from_slice(bytes).map_err(|source| Error::ManifestParse { source })?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Serialize the manifest as pretty JSON plus a trailing newline.
    ///
    /// # Errors
    ///
    /// [`Error::Json`] when serialization fails (it cannot for this
    /// shape).
    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        let mut body =
            serde_json::to_vec_pretty(self).map_err(|source| Error::Json { line: 0, source })?;
        body.push(b'\n');
        Ok(body)
    }

    /// The listed files, sorted by path.
    #[must_use]
    pub fn files(&self) -> &[FileEntry] {
        &self.data.files
    }

    /// Validate the envelope, every entry, and the content hash.
    ///
    /// # Errors
    ///
    /// [`Error::Snapshot`] naming the first offender.
    pub fn validate(&self) -> Result<(), Error> {
        if self.fmt != FMT {
            return Err(Error::Snapshot {
                path: String::new(),
                class: Mutation::ManifestKind,
                expected: Some(FMT.to_owned()),
                found: Some(self.fmt.clone()),
            });
        }
        if self.ver == 0 || self.ver > VER {
            return Err(Error::Snapshot {
                path: String::new(),
                class: Mutation::ManifestVersion,
                expected: Some(VER.to_string()),
                found: Some(self.ver.to_string()),
            });
        }
        if self.kind != SNAPSHOT_KIND {
            return Err(Error::Snapshot {
                path: String::new(),
                class: Mutation::ManifestKind,
                expected: Some(SNAPSHOT_KIND.to_owned()),
                found: Some(self.kind.clone()),
            });
        }
        if self.updated_at.is_empty() {
            return Err(Error::EmptyUpdatedAt);
        }
        let mut previous: Option<&str> = None;
        for entry in &self.data.files {
            validate_rel_path(&entry.path)?;
            if !is_hex64(&entry.hash) {
                return Err(Error::Snapshot {
                    path: entry.path.clone(),
                    class: Mutation::ManifestHash,
                    expected: Some("64 lowercase hex characters".to_owned()),
                    found: Some(entry.hash.clone()),
                });
            }
            if let Some(prev) = previous {
                match entry.path.as_str().cmp(prev) {
                    Ordering::Equal => {
                        return Err(Error::Snapshot {
                            path: entry.path.clone(),
                            class: Mutation::DuplicatePath,
                            expected: None,
                            found: None,
                        });
                    }
                    Ordering::Less => {
                        return Err(Error::Snapshot {
                            path: entry.path.clone(),
                            class: Mutation::ManifestUnsorted,
                            expected: Some(prev.to_owned()),
                            found: Some(entry.path.clone()),
                        });
                    }
                    Ordering::Greater => {}
                }
            }
            previous = Some(&entry.path);
        }
        let computed = content_hash(&self.data.files);
        if computed != self.data.content_hash {
            return Err(Error::Snapshot {
                path: String::new(),
                class: Mutation::ManifestTampered,
                expected: Some(computed),
                found: Some(self.data.content_hash.clone()),
            });
        }
        Ok(())
    }
}

/// Take a snapshot of `dir` and write the manifest to `manifest_out`.
///
/// Walks at most [`MAX_DEPTH`] levels, hashes every regular file, and
/// writes the manifest atomically (temporary sibling plus rename). The
/// manifest path must lie outside `dir` (a manifest cannot snapshot
/// itself).
///
/// # Errors
///
/// [`Error::Snapshot`] for an empty, unreadable, or unsupported tree, and
/// [`Error::Io`] for file or manifest-write failures.
pub fn snapshot(dir: &Path, manifest_out: &Path) -> Result<Manifest, Error> {
    snapshot_at(dir, manifest_out, &now_rfc3339()?)
}

/// [`snapshot`] with an explicit `updated_at` stamp (deterministic
/// manifests for tests and replay).
///
/// # Errors
///
/// As [`snapshot`].
pub fn snapshot_at(dir: &Path, manifest_out: &Path, updated_at: &str) -> Result<Manifest, Error> {
    let dir_abs = std::path::absolute(dir)?;
    let out_abs = std::path::absolute(manifest_out)?;
    if out_abs.starts_with(&dir_abs) {
        return Err(Error::Snapshot {
            path: manifest_out.display().to_string(),
            class: Mutation::UnsafePath,
            expected: Some("a manifest path outside the snapshotted directory".to_owned()),
            found: None,
        });
    }
    let walked = walk(dir)?;
    if walked.is_empty() {
        return Err(Error::Snapshot {
            path: dir.display().to_string(),
            class: Mutation::Empty,
            expected: None,
            found: None,
        });
    }
    let mut files = Vec::with_capacity(walked.len());
    for item in walked {
        let full = dir.join(&item.rel);
        let (hash, size) = hash_file(&full)?;
        files.push(FileEntry {
            path: item.rel,
            size,
            mtime_ms: item.mtime_ms,
            hash,
        });
    }
    let manifest = Manifest::new(files, updated_at)?;
    write_atomic(manifest_out, &manifest.to_bytes()?)?;
    Ok(manifest)
}

/// Recompute `dir` and compare it with `manifest`.
///
/// The returned error names the first offender in path order.
///
/// # Errors
///
/// [`Error::Snapshot`] with the mutation class, or [`Error::Io`].
pub fn verify(dir: &Path, manifest: &Manifest) -> Result<Verified, Error> {
    manifest.validate()?;
    let walked = walk(dir)?;
    let mut disk = walked.into_iter().peekable();
    let mut expected = manifest.data.files.iter().peekable();
    let mut files = 0usize;
    let mut bytes = 0u64;
    loop {
        match (expected.peek(), disk.peek()) {
            (Some(e), Some(d)) => match e.path.cmp(&d.rel) {
                Ordering::Less => {
                    return Err(Error::Snapshot {
                        path: e.path.clone(),
                        class: Mutation::Removed,
                        expected: Some(e.hash.clone()),
                        found: None,
                    });
                }
                Ordering::Greater => {
                    return Err(Error::Snapshot {
                        path: d.rel.clone(),
                        class: Mutation::Added,
                        expected: None,
                        found: Some(d.size.to_string()),
                    });
                }
                Ordering::Equal => {
                    let (hash, size) = hash_file(&dir.join(&d.rel))?;
                    if size != e.size {
                        return Err(Error::Snapshot {
                            path: e.path.clone(),
                            class: Mutation::Resized,
                            expected: Some(e.size.to_string()),
                            found: Some(size.to_string()),
                        });
                    }
                    if hash != e.hash {
                        return Err(Error::Snapshot {
                            path: e.path.clone(),
                            class: Mutation::Modified,
                            expected: Some(e.hash.clone()),
                            found: Some(hash),
                        });
                    }
                    files += 1;
                    bytes += size;
                    expected.next();
                    disk.next();
                }
            },
            (Some(e), None) => {
                return Err(Error::Snapshot {
                    path: e.path.clone(),
                    class: Mutation::Removed,
                    expected: Some(e.hash.clone()),
                    found: None,
                });
            }
            (None, Some(d)) => {
                return Err(Error::Snapshot {
                    path: d.rel.clone(),
                    class: Mutation::Added,
                    expected: None,
                    found: Some(d.size.to_string()),
                });
            }
            (None, None) => break,
        }
    }
    Ok(Verified {
        files,
        bytes,
        content_hash: manifest.data.content_hash.clone(),
    })
}

/// Verify `dir` against `manifest` and return a reader over it.
///
/// This is the immutable-input contract: no data is handed out unless the
/// whole snapshot verifies.
///
/// # Errors
///
/// Any [`verify`] refusal.
pub fn load(dir: &Path, manifest: &Manifest) -> Result<SnapshotReader, Error> {
    let verified = verify(dir, manifest)?;
    Ok(SnapshotReader {
        dir: dir.to_path_buf(),
        manifest: manifest.clone(),
        verified,
    })
}

impl SnapshotReader {
    /// The verified file entries.
    #[must_use]
    pub fn entries(&self) -> &[FileEntry] {
        &self.manifest.data.files
    }

    /// What verification established.
    #[must_use]
    pub fn verified(&self) -> &Verified {
        &self.verified
    }

    /// The full path of a listed file, or `None` when it is not in the
    /// manifest.
    #[must_use]
    pub fn path(&self, rel: &str) -> Option<PathBuf> {
        self.manifest
            .data
            .files
            .binary_search_by(|entry| entry.path.as_str().cmp(rel))
            .ok()
            .map(|_index| self.dir.join(rel))
    }

    /// Open a listed file.
    ///
    /// The snapshot was verified at load; this handle is not re-checked
    /// (use [`SnapshotReader::read`] to re-verify the bytes).
    ///
    /// # Errors
    ///
    /// [`Error::Snapshot`] with [`Mutation::NotListed`] for a path outside
    /// the manifest, or [`Error::Io`].
    pub fn open(&self, rel: &str) -> Result<File, Error> {
        let full = self.path(rel).ok_or_else(|| Error::Snapshot {
            path: rel.to_owned(),
            class: Mutation::NotListed,
            expected: None,
            found: None,
        })?;
        Ok(File::open(full)?)
    }

    /// Read a listed file whole, re-checking it against the manifest.
    ///
    /// # Errors
    ///
    /// [`Error::Snapshot`] with [`Mutation::NotListed`] for a path outside
    /// the manifest, with [`Mutation::Modified`] when the bytes changed
    /// after load, or [`Error::Io`].
    pub fn read(&self, rel: &str) -> Result<Vec<u8>, Error> {
        let entry = self
            .manifest
            .data
            .files
            .iter()
            .find(|candidate| candidate.path == rel)
            .ok_or_else(|| Error::Snapshot {
                path: rel.to_owned(),
                class: Mutation::NotListed,
                expected: None,
                found: None,
            })?;
        let mut file = File::open(self.dir.join(rel))?;
        let mut body = Vec::new();
        file.read_to_end(&mut body)?;
        let hash = hex(&sha256(&body));
        if body.len() as u64 != entry.size || hash != entry.hash {
            return Err(Error::Snapshot {
                path: rel.to_owned(),
                class: Mutation::Modified,
                expected: Some(entry.hash.clone()),
                found: Some(hash),
            });
        }
        Ok(body)
    }
}

/// One file found by the walk (before hashing).
struct Walked {
    rel: String,
    size: u64,
    mtime_ms: i64,
}

/// Walk a directory tree, bounded depth, sorted paths, regular files only.
fn walk(root: &Path) -> Result<Vec<Walked>, Error> {
    let meta = std::fs::metadata(root)?;
    if !meta.is_dir() {
        return Err(Error::Snapshot {
            path: root.display().to_string(),
            class: Mutation::NotADirectory,
            expected: None,
            found: None,
        });
    }
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    let mut out = Vec::new();
    while let Some((dir, depth)) = stack.pop() {
        let mut entries: Vec<std::fs::DirEntry> =
            std::fs::read_dir(&dir)?.collect::<Result<Vec<_>, std::io::Error>>()?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                if depth >= MAX_DEPTH {
                    return Err(Error::Snapshot {
                        path: path.display().to_string(),
                        class: Mutation::DepthExceeded,
                        expected: Some(MAX_DEPTH.to_string()),
                        found: Some((depth + 1).to_string()),
                    });
                }
                stack.push((path, depth + 1));
            } else if file_type.is_file() {
                let rel = relative(root, &path)?;
                let metadata = entry.metadata()?;
                out.push(Walked {
                    rel,
                    size: metadata.len(),
                    mtime_ms: mtime_ms(&metadata),
                });
            } else {
                return Err(Error::Snapshot {
                    path: path.display().to_string(),
                    class: Mutation::UnsupportedEntry,
                    expected: Some("regular file or directory".to_owned()),
                    found: None,
                });
            }
        }
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(out)
}

/// Root-relative path with `/` separators; refuses non-UTF-8.
fn relative(root: &Path, path: &Path) -> Result<String, Error> {
    let rel = path.strip_prefix(root).map_err(|_| Error::Snapshot {
        path: path.display().to_string(),
        class: Mutation::UnsafePath,
        expected: None,
        found: None,
    })?;
    let mut parts: Vec<&str> = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                parts.push(part.to_str().ok_or_else(|| Error::Snapshot {
                    path: path.display().to_string(),
                    class: Mutation::NonUtf8Path,
                    expected: None,
                    found: None,
                })?);
            }
            _ => {
                return Err(Error::Snapshot {
                    path: path.display().to_string(),
                    class: Mutation::UnsafePath,
                    expected: None,
                    found: None,
                });
            }
        }
    }
    Ok(parts.join("/"))
}

/// A manifest path must be relative, non-empty, and free of `.`/`..`.
fn validate_rel_path(path: &str) -> Result<(), Error> {
    let refuse = || Error::Snapshot {
        path: path.to_owned(),
        class: Mutation::UnsafePath,
        expected: Some("relative path with no . or .. components".to_owned()),
        found: Some(path.to_owned()),
    };
    if path.is_empty() || path.contains('\0') {
        return Err(refuse());
    }
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return Err(refuse());
    }
    let mut any = false;
    for component in candidate.components() {
        match component {
            Component::Normal(_) => any = true,
            _ => return Err(refuse()),
        }
    }
    if !any {
        return Err(refuse());
    }
    Ok(())
}

/// True when `s` is exactly [`HASH_HEX`] lowercase hex characters.
fn is_hex64(s: &str) -> bool {
    s.len() == HASH_HEX
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The canonical content hash: SHA-256 over the sorted `(path, hash)`
/// list, each path length-prefixed so the encoding is unambiguous.
fn content_hash(files: &[FileEntry]) -> String {
    let mut sorted: Vec<&FileEntry> = files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut hasher = Sha256::new();
    for entry in sorted {
        hasher.update(&(entry.path.len() as u64).to_le_bytes());
        hasher.update(entry.path.as_bytes());
        hasher.update(entry.hash.as_bytes());
    }
    hex(&hasher.finalize())
}

/// Whole-file SHA-256, streamed.
fn hash_file(path: &Path) -> Result<(String, u64), Error> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        hasher.update(buffer.get(..read).unwrap_or(&[]));
    }
    Ok((hex(&hasher.finalize()), total))
}

/// Modification time in milliseconds since the Unix epoch (0 before it).
fn mtime_ms(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|since| i64::try_from(since.as_millis()).ok())
        .unwrap_or(0)
}

/// Write atomically: temporary sibling plus rename.
fn write_atomic(path: &Path, body: &[u8]) -> Result<(), Error> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

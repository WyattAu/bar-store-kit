//! `bar-snapshot`: take and verify content-addressed data snapshots.
//!
//! ```text
//! bar-snapshot take <dir> <manifest>
//! bar-snapshot verify <dir> <manifest>
//! ```
//!
//! `take` walks a data directory, hashes every file, and writes the
//! estate.data manifest (`kind = bar-store.snapshot`). `verify` recomputes
//! the directory and refuses any mutation, naming the first offender.
//! Exit codes: 0 verified, 1 mutation, 2 usage or I/O error.

use std::path::PathBuf;
use std::process::ExitCode;

use bar_store_kit::{snapshot, verify, Manifest};

enum Command {
    Take { dir: PathBuf, manifest: PathBuf },
    Verify { dir: PathBuf, manifest: PathBuf },
}

fn parse_args() -> Result<Command, String> {
    let mut it = std::env::args().skip(1);
    let verb = it.next().ok_or_else(|| {
        "usage: bar-snapshot take <dir> <manifest> | verify <dir> <manifest>".to_owned()
    })?;
    if verb == "-h" || verb == "--help" {
        println!(
            "usage: bar-snapshot take <dir> <manifest>\n\
             \x20      bar-snapshot verify <dir> <manifest>\n\
             exit 0 verified, 1 mutation, 2 error"
        );
        std::process::exit(0);
    }
    let dir = it
        .next()
        .ok_or_else(|| format!("{verb} needs a directory"))?;
    let manifest = it
        .next()
        .ok_or_else(|| format!("{verb} needs a manifest path"))?;
    if let Some(extra) = it.next() {
        return Err(format!("unexpected argument {extra:?}"));
    }
    let dir = PathBuf::from(dir);
    let manifest = PathBuf::from(manifest);
    match verb.as_str() {
        "take" => Ok(Command::Take { dir, manifest }),
        "verify" => Ok(Command::Verify { dir, manifest }),
        other => Err(format!("unknown verb {other:?} (take or verify)")),
    }
}

fn run() -> Result<ExitCode, String> {
    match parse_args()? {
        Command::Take { dir, manifest } => {
            let taken = snapshot(&dir, &manifest).map_err(|e| e.to_string())?;
            println!(
                "took snapshot: {} files, {} bytes, content {}",
                taken.files().len(),
                taken.files().iter().map(|f| f.size).sum::<u64>(),
                taken.data.content_hash
            );
            println!("manifest written to {}", manifest.display());
            Ok(ExitCode::SUCCESS)
        }
        Command::Verify { dir, manifest } => {
            let bytes =
                std::fs::read(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
            // A manifest that does not validate is a failed verification,
            // not a CLI misuse: exit 1 like any other mutation.
            let parsed = match Manifest::from_bytes(&bytes) {
                Ok(parsed) => parsed,
                Err(e) => {
                    eprintln!("bar-snapshot: {e}");
                    return Ok(ExitCode::from(1));
                }
            };
            match verify(&dir, &parsed) {
                Ok(verified) => {
                    println!(
                        "verified: {} files, {} bytes, content {}",
                        verified.files, verified.bytes, verified.content_hash
                    );
                    Ok(ExitCode::SUCCESS)
                }
                Err(e) => {
                    eprintln!("bar-snapshot: {e}");
                    Ok(ExitCode::from(1))
                }
            }
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(message) => {
            eprintln!("bar-snapshot: {message}");
            ExitCode::from(2)
        }
    }
}

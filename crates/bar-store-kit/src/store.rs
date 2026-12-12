//! The store: append-only JSONL files of envelope records, plus the
//! legacy bare-row reader.
//!
//! File shape (one series per file):
//!
//! - each non-empty line is either one estate.data envelope record
//!   (canonical) or one bare row (legacy tapes, read-only),
//! - a file is one shape or the other, never mixed,
//! - timestamps are strictly increasing across the whole file: on read
//!   every row is checked against the previous one, on append the first
//!   new row must be greater than the last stored row (no duplicate
//!   timestamps, no reordering).
//!
//! JSONL is the chosen shape because it is streaming-friendly (a reader
//! needs one row of memory per line), line-diff-friendly (a batch is one
//! line), and append-only (a write is one `O_APPEND` write, no rewrite).

use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use serde_json::Value;

use crate::bar::Bar;
use crate::envelope::{check_next, Provenance, Record, Row, SeriesSpec, FMT, VER};
use crate::error::Error;
use crate::interval::Interval;
use crate::tick::Tick;
use crate::time::now_rfc3339;

/// A fully-read store file.
#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    /// Symbol, when the file is enveloped.
    pub symbol: Option<String>,
    /// Interval, when the file is enveloped.
    pub interval: Option<Interval>,
    /// Envelope kind, when the file is enveloped.
    pub kind: Option<String>,
    /// One entry per enveloped record (empty for legacy files).
    pub provenance: Vec<Provenance>,
    /// All rows in file order.
    pub rows: Vec<Row>,
}

/// Read and validate every line of a store file.
///
/// Both shapes are accepted: estate.data envelope records, or legacy
/// bare rows (serde aliases: `t/o/h/l/c/v`, `px/sz/side`). Enveloped
/// records are checked for format, version, kind consistency, and row
/// ordering; legacy rows for values and ordering.
///
/// # Errors
///
/// The first violated rule, with the 1-based line number where the
/// failure is line-local.
pub fn read_series(path: &Path) -> Result<Series, Error> {
    let file = std::fs::File::open(path)?;
    let reader = BufReader::new(file);
    let mut series = Series {
        symbol: None,
        interval: None,
        kind: None,
        provenance: Vec::new(),
        rows: Vec::new(),
    };
    let mut mode: Option<bool> = None; // Some(true) = enveloped, Some(false) = legacy
    let mut previous: Option<i64> = None;
    for (idx, line) in reader.lines().enumerate() {
        let line_no = idx + 1;
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed).map_err(|source| Error::Json {
            line: line_no,
            source,
        })?;
        let is_envelope = value.get("fmt").is_some();
        match mode {
            None => mode = Some(is_envelope),
            Some(m) if m != is_envelope => return Err(Error::MixedFormats { line: line_no }),
            Some(_) => {}
        }
        if is_envelope {
            read_envelope_line(&value, line_no, &mut series, &mut previous)?;
        } else {
            read_legacy_line(&value, line_no, &mut series, &mut previous)?;
        }
    }
    Ok(series)
}

fn read_envelope_line(
    value: &Value,
    line_no: usize,
    series: &mut Series,
    previous: &mut Option<i64>,
) -> Result<(), Error> {
    // Version and format are checked on the raw value FIRST so a newer
    // envelope is refused loudly even when its payload shape changed.
    let ver = value.get("ver").and_then(Value::as_u64).unwrap_or(0);
    if ver > u64::from(VER) {
        return Err(Error::VersionTooNew {
            line: line_no,
            ver: u32::try_from(ver).unwrap_or(u32::MAX),
            known: VER,
        });
    }
    let fmt = value.get("fmt").and_then(Value::as_str).unwrap_or("");
    if fmt != FMT {
        return Err(Error::EnvelopeFormat {
            line: line_no,
            found: fmt.to_owned(),
        });
    }
    let record: Record = serde_json::from_value(value.clone()).map_err(|source| Error::Json {
        line: line_no,
        source,
    })?;
    record.validate(line_no)?;
    if let Some(kind) = &series.kind {
        if &record.kind != kind {
            return Err(Error::KindMismatch {
                line: line_no,
                expected: kind.clone(),
                found: record.kind.clone(),
            });
        }
    } else {
        series.kind = Some(record.kind.clone());
        series.symbol = Some(record.data.symbol.clone());
        series.interval = Some(record.data.interval);
    }
    for row in &record.data.rows {
        check_next(*previous, row.ts_ms())?;
        *previous = Some(row.ts_ms());
    }
    series.provenance.push(record.data.provenance);
    series.rows.extend(record.data.rows);
    Ok(())
}

fn read_legacy_line(
    value: &Value,
    line_no: usize,
    series: &mut Series,
    previous: &mut Option<i64>,
) -> Result<(), Error> {
    let row: Row = serde_json::from_value(value.clone()).map_err(|source| Error::Json {
        line: line_no,
        source,
    })?;
    row.validate().map_err(|source| Error::InvalidRow {
        line: line_no,
        source,
    })?;
    if let Some(first) = series.rows.first() {
        if core::mem::discriminant(first) != core::mem::discriminant(&row) {
            return Err(Error::MixedRowTypes { line: line_no });
        }
    }
    check_next(*previous, row.ts_ms())?;
    *previous = Some(row.ts_ms());
    series.rows.push(row);
    Ok(())
}

/// Read every bar row of a store file (enveloped or legacy bare JSONL).
///
/// This is the adoption entry point: an existing candles tape reads
/// through it unchanged, with the value and ordering contract enforced.
///
/// # Errors
///
/// Any [`read_series`] error, plus [`Error::NotBars`] when the file
/// contains tick rows.
pub fn read_bars(path: &Path) -> Result<Vec<Bar>, Error> {
    let series = read_series(path)?;
    if series.interval == Some(Interval::Tick) {
        return Err(Error::NotBars);
    }
    let mut bars = Vec::with_capacity(series.rows.len());
    for row in series.rows {
        match row {
            Row::Bar(b) => bars.push(b),
            Row::Tick(_) => return Err(Error::NotBars),
        }
    }
    Ok(bars)
}

/// Read every tick row of a store file.
///
/// # Errors
///
/// Any [`read_series`] error, plus [`Error::NotTicks`] when the file
/// contains bar rows.
pub fn read_ticks(path: &Path) -> Result<Vec<Tick>, Error> {
    let series = read_series(path)?;
    if let Some(interval) = series.interval {
        if !interval.is_tick() {
            return Err(Error::NotTicks);
        }
    }
    let mut ticks = Vec::with_capacity(series.rows.len());
    for row in series.rows {
        match row {
            Row::Tick(t) => ticks.push(t),
            Row::Bar(_) => return Err(Error::NotTicks),
        }
    }
    Ok(ticks)
}

/// Append one batch, stamping `updated_at` with the current UTC time.
///
/// # Errors
///
/// Any [`append_with`] error, plus [`Error::Clock`].
pub fn append(
    path: &Path,
    spec: &SeriesSpec,
    provenance: &Provenance,
    rows: &[Row],
) -> Result<(), Error> {
    let updated_at = now_rfc3339()?;
    append_with(path, spec, provenance, rows, &updated_at)
}

/// Append one validated batch to a store file.
///
/// Creates the file when missing. Refuses to append to a legacy file
/// (migrate it first), to a file of another series, or a batch whose
/// first timestamp is not greater than the last stored timestamp.
///
/// # Errors
///
/// The first violated rule.
pub fn append_with(
    path: &Path,
    spec: &SeriesSpec,
    provenance: &Provenance,
    rows: &[Row],
    updated_at: &str,
) -> Result<(), Error> {
    let record = Record::new(spec, provenance, rows.to_vec(), updated_at)?;
    match std::fs::metadata(path) {
        Ok(meta) if meta.len() > 0 => {
            let series = read_series(path)?;
            match (&series.kind, series.rows.last()) {
                (Some(kind), _) if kind != &record.kind => {
                    return Err(Error::KindMismatch {
                        line: 0,
                        expected: kind.clone(),
                        found: record.kind.clone(),
                    });
                }
                (None, _) => return Err(Error::MixedFormats { line: 0 }),
                (_, Some(last)) => {
                    if let Some(first) = record.data.rows.first() {
                        check_next(Some(last.ts_ms()), first.ts_ms())?;
                    }
                }
                _ => {}
            }
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let mut line =
        serde_json::to_string(&record).map_err(|source| Error::Json { line: 0, source })?;
    line.push('\n');
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(line.as_bytes())?;
    file.sync_data()?;
    Ok(())
}

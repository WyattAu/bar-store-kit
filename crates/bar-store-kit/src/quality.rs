//! Data-quality checks over stored tapes: the Q1-3 gate that runs before
//! any research consumes data.
//!
//! The strict store contract ([`crate::read_series`]) refuses a bad tape;
//! this module REPORTS instead, so historical captures can be triaged
//! (quarantined, repaired at source, or retired) without weakening the
//! contract. Every check is a streaming counter plus a bounded example
//! list; hostile bytes become findings, never panics, and a mid-stream
//! read error is counted (`io_errors`) and quarantines instead of
//! silently truncating the report. Only a file that cannot be opened is
//! an [`Error`].
//!
//! Checks (each has its own findings struct):
//!
//! - **C1 parse**: lines that do not parse into a [`crate::Bar`] or
//!   [`crate::Tick`] (count + first offending line numbers). A row whose
//!   numeric fields are JSON strings is coerced and counted as
//!   `coerced` (documented: the fleet's capture tapes encode numbers as
//!   strings; coercion is the adapter's job and is reported, not
//!   hidden). Envelope records are read through `data.rows`.
//! - **C2 monotonic**: timestamps strictly increasing; a row whose
//!   timestamp is smaller than the previous one is a reversal.
//! - **C3 duplicates**: a repeated timestamp (adjacent or not), and a
//!   row bit-identical to an earlier row. Both are tracked in bounded
//!   sets: past `max_tracked`, the check stops tracking and reports
//!   `truncated` instead of silently forgetting.
//! - **C4 gaps**: consecutive-timestamp deltas above
//!   `gap_multiple * nominal_ms` (the nominal interval is a parameter;
//!   the 10 largest gaps are kept).
//! - **C5 staleness**: the newest timestamp older than `stale_after_ms`
//!   relative to `now_ms`.
//! - **C6 outliers**: non-positive prices (bar OHLC or tick price),
//!   negative volume/size, and log-return jumps: for each consecutive
//!   price pair the return `r = ln(p / p_prev)` is compared against a
//!   trailing window (Welford sums over the previous `jump_window`
//!   returns); once the window is full, `|r - mean| > sigma_mult *
//!   sigma` flags a jump. The window is warm-up-only for the first
//!   `jump_window` returns, documented.
//! - **C7 schema**: the row-level contract rules reported per row:
//!   `high >= max(open, close)`, `low <= min(open, close)`, non-finite
//!   values, negative timestamps.
//!
//! Verdict: a file is `quarantine` when any parse failure, reversal,
//! duplicate, absolute outlier (non-positive price, negative size), or
//! schema violation is present, or (for bar tapes) when a gap is
//! present. Two counts are advisory and never quarantine on their own:
//! log-return jumps (a sigma rule is a review signal, not a contract:
//! fat-tailed returns are normal) and staleness (a freshness flag,
//! expected true on historical rotations).
//!
//! The report serializes into an estate.data envelope
//! (`kind = bar-quality.report`).

use std::collections::{BTreeMap, HashSet};
use std::io::BufRead;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::envelope::{FMT, VER};
use crate::error::Error;
use crate::interval::Interval;

/// The envelope kind of a quality report.
pub const REPORT_KIND: &str = "bar-quality.report";

/// One documented finding example (bounded per check).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Example {
    /// 1-based line number.
    pub line: u64,
    /// Human-readable detail (bounded).
    pub detail: String,
}

/// One gap between consecutive timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    /// Timestamp of the earlier row.
    pub from_ts: i64,
    /// Timestamp of the later row.
    pub to_ts: i64,
    /// `to_ts - from_ts` in milliseconds.
    pub delta_ms: i64,
    /// 1-based line of the earlier row.
    pub from_line: u64,
    /// 1-based line of the later row.
    pub to_line: u64,
}

/// C1: parse findings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseFindings {
    /// Non-empty lines read.
    pub lines: u64,
    /// Rows parsed (bars + ticks, envelope rows included).
    pub parsed: u64,
    /// Rows parsed only after coercing string-encoded numbers.
    pub coerced: u64,
    /// Lines that did not parse.
    pub unparsable: u64,
    /// Mid-stream read errors (the findings then cover only the bytes
    /// read so far, and the file is quarantined).
    pub io_errors: u64,
    /// First offending lines.
    pub examples: Vec<Example>,
}

/// C2: monotonicity findings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonotonicFindings {
    /// Rows whose timestamp is smaller than the previous row's.
    pub reversals: u64,
    /// First offending rows.
    pub examples: Vec<Example>,
}

/// C3: duplicate findings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateFindings {
    /// Rows whose timestamp was already seen.
    pub duplicate_ts: u64,
    /// Rows bit-identical to an earlier row.
    pub duplicate_rows: u64,
    /// True when the tracking cap was hit and later duplicates may be
    /// uncounted.
    pub truncated: bool,
    /// First offending rows.
    pub examples: Vec<Example>,
}

/// C4: gap findings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GapFindings {
    /// The nominal interval used, in milliseconds (None: not checked).
    pub nominal_ms: Option<i64>,
    /// The documented multiple of the nominal interval.
    pub gap_multiple: u32,
    /// Deltas above the threshold.
    pub gaps: u64,
    /// The 10 largest gaps, descending.
    pub largest: Vec<Gap>,
}

/// C5: staleness findings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StalenessFindings {
    /// The newest timestamp seen.
    pub newest_ts: Option<i64>,
    /// The reference "now" in milliseconds.
    pub now_ms: i64,
    /// The staleness threshold in milliseconds.
    pub stale_after_ms: i64,
    /// True when `newest_ts` is older than the threshold.
    pub stale: bool,
}

/// C6: outlier findings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutlierFindings {
    /// Rows with a non-positive price.
    pub non_positive_price: u64,
    /// Rows with negative volume or size.
    pub negative_size: u64,
    /// Log-return jumps above the sigma rule.
    pub jumps: u64,
    /// The sigma multiple of the jump rule.
    pub sigma_mult: f64,
    /// The trailing window of the jump rule.
    pub jump_window: usize,
    /// First offending rows.
    pub examples: Vec<Example>,
}

impl Default for OutlierFindings {
    fn default() -> Self {
        Self {
            non_positive_price: 0,
            negative_size: 0,
            jumps: 0,
            sigma_mult: 8.0,
            jump_window: 500,
            examples: Vec::new(),
        }
    }
}

/// C7: schema findings (reported per row, never rejected here).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaFindings {
    /// `high < max(open, close)`.
    pub high_below_body: u64,
    /// `low > min(open, close)`.
    pub low_above_body: u64,
    /// A value was NaN or infinite.
    pub non_finite: u64,
    /// The timestamp was negative.
    pub negative_ts: u64,
    /// First offending rows.
    pub examples: Vec<Example>,
}

/// The verdict of one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// No structural findings.
    Healthy,
    /// Structural findings; do not consume before triage.
    Quarantine,
}

impl Verdict {
    /// The on-report string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Quarantine => "quarantine",
        }
    }
}

/// Everything the gate found in one file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Findings {
    /// File path (`<stdin>` for standard input).
    pub path: String,
    /// Rows parsed.
    pub rows: u64,
    /// Bar rows parsed.
    pub bars: u64,
    /// Tick rows parsed.
    pub ticks: u64,
    /// First row timestamp.
    pub first_ts: Option<i64>,
    /// Newest row timestamp.
    pub newest_ts: Option<i64>,
    /// C1.
    pub parse: ParseFindings,
    /// C2.
    pub monotonic: MonotonicFindings,
    /// C3.
    pub duplicates: DuplicateFindings,
    /// C4.
    pub gaps: GapFindings,
    /// C5.
    pub staleness: StalenessFindings,
    /// C6.
    pub outliers: OutlierFindings,
    /// C7.
    pub schema: SchemaFindings,
    /// The verdict.
    pub verdict: Verdict,
}

impl Findings {
    fn new(path: String, config: &QualityConfig) -> Self {
        let nominal = config.nominal_ms.filter(|n| *n > 0);
        Self {
            path,
            rows: 0,
            bars: 0,
            ticks: 0,
            first_ts: None,
            newest_ts: None,
            parse: ParseFindings::default(),
            monotonic: MonotonicFindings::default(),
            duplicates: DuplicateFindings::default(),
            gaps: GapFindings {
                nominal_ms: nominal,
                gap_multiple: config.gap_multiple,
                gaps: 0,
                largest: Vec::new(),
            },
            staleness: StalenessFindings {
                newest_ts: None,
                now_ms: config.now_ms,
                stale_after_ms: config.stale_after_ms,
                stale: false,
            },
            outliers: OutlierFindings {
                sigma_mult: config.sigma_mult,
                jump_window: config.jump_window,
                ..OutlierFindings::default()
            },
            schema: SchemaFindings::default(),
            verdict: Verdict::Healthy,
        }
    }

    /// Recompute the verdict and the derived fields.
    fn finish(&mut self) {
        self.staleness.newest_ts = self.newest_ts;
        self.staleness.stale = match self.newest_ts {
            Some(ts) => ts
                .saturating_add(self.staleness.stale_after_ms)
                .lt(&self.staleness.now_ms),
            None => false,
        };
        let structural = self.parse.unparsable > 0
            || self.parse.io_errors > 0
            || self.monotonic.reversals > 0
            || self.duplicates.duplicate_ts > 0
            || self.duplicates.duplicate_rows > 0
            || self.outliers.non_positive_price > 0
            || self.outliers.negative_size > 0
            || self.schema.high_below_body > 0
            || self.schema.low_above_body > 0
            || self.schema.non_finite > 0
            || self.schema.negative_ts > 0
            || (self.bars > 0 && self.gaps.gaps > 0);
        self.verdict = if structural {
            Verdict::Quarantine
        } else {
            Verdict::Healthy
        };
    }
}

/// The knobs of the gate, all documented.
#[derive(Debug, Clone, PartialEq)]
pub struct QualityConfig {
    /// The nominal interval for the gap check; None disables C4.
    pub nominal_ms: Option<i64>,
    /// A delta is a gap when it exceeds this multiple of the nominal.
    pub gap_multiple: u32,
    /// C5 threshold in milliseconds.
    pub stale_after_ms: i64,
    /// The reference time for C5, milliseconds since the Unix epoch.
    pub now_ms: i64,
    /// C6 jump threshold in trailing-window sigmas.
    pub sigma_mult: f64,
    /// C6 trailing window of log returns (warm-up: the first
    /// `jump_window` returns are never flagged).
    pub jump_window: usize,
    /// Examples kept per check.
    pub max_examples: usize,
    /// Distinct timestamps / rows tracked for C3 before `truncated`.
    pub max_tracked: usize,
}

impl QualityConfig {
    /// The nominal interval in milliseconds for a bar interval.
    #[must_use]
    pub fn nominal_for(interval: Interval) -> Option<i64> {
        interval.duration_ms()
    }
}

impl Default for QualityConfig {
    fn default() -> Self {
        Self {
            nominal_ms: None,
            gap_multiple: 10,
            stale_after_ms: 86_400_000,
            now_ms: system_now_ms(),
            sigma_mult: 8.0,
            jump_window: 500,
            max_examples: 5,
            max_tracked: 8_000_000,
        }
    }
}

/// Milliseconds since the Unix epoch, 0 when the clock is before it.
#[must_use]
pub fn system_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Parse a human duration (`500ms`, `90s`, `30m`, `24h`, `7d`) to
/// milliseconds. `None` on an unknown unit or overflow.
#[must_use]
pub fn parse_duration_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let split = s.find(|c: char| !c.is_ascii_digit() && c != '.');
    let (num, unit) = match split {
        Some(i) => s.split_at(i),
        None => (s, "ms"),
    };
    if num.is_empty() {
        return None;
    }
    let value: i64 = num.parse().ok()?;
    let factor: i64 = match unit.trim() {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    };
    value.checked_mul(factor)
}

/// The ring index of a bounded window: always below `cap` when
/// `cap >= 1` (kani-proven in `verify`).
#[must_use]
pub(crate) fn ring_index(counter: u64, cap: usize) -> usize {
    let cap_u64 = u64::try_from(cap).unwrap_or(u64::MAX).max(1);
    usize::try_from(counter % cap_u64).unwrap_or(0)
}

/// One parsed row, unvalidated (the gate reports contract violations
/// instead of refusing the row).
#[derive(Debug, Clone, Copy)]
enum Values {
    Bar {
        open: f64,
        high: f64,
        low: f64,
        close: f64,
        volume: f64,
    },
    Tick {
        price: f64,
        size: f64,
    },
}

impl Values {
    const fn is_bar(self) -> bool {
        matches!(self, Self::Bar { .. })
    }

    fn prices(self) -> [f64; 4] {
        match self {
            Self::Bar {
                open,
                high,
                low,
                close,
                ..
            } => [open, high, low, close],
            Self::Tick { price, .. } => [price, f64::NAN, f64::NAN, f64::NAN],
        }
    }

    const fn series_price(self) -> f64 {
        match self {
            Self::Bar { close, .. } => close,
            Self::Tick { price, .. } => price,
        }
    }

    const fn size(self) -> f64 {
        match self {
            Self::Bar { volume, .. } => volume,
            Self::Tick { size, .. } => size,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct QRow {
    ts: i64,
    values: Values,
}

/// A bit-exact row identity for C3 exact-duplicate counting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RowKey {
    Bar {
        ts: i64,
        open: u64,
        high: u64,
        low: u64,
        close: u64,
        volume: u64,
    },
    Tick {
        ts: i64,
        price: u64,
        size: u64,
        side: u8,
    },
}

impl RowKey {
    fn of(row: &QRow, side: u8) -> Self {
        match row.values {
            Values::Bar {
                open,
                high,
                low,
                close,
                volume,
            } => Self::Bar {
                ts: row.ts,
                open: open.to_bits(),
                high: high.to_bits(),
                low: low.to_bits(),
                close: close.to_bits(),
                volume: volume.to_bits(),
            },
            Values::Tick { price, size } => Self::Tick {
                ts: row.ts,
                price: price.to_bits(),
                size: size.to_bits(),
                side,
            },
        }
    }
}

/// The streaming checker for one file.
struct Checker<'a> {
    config: &'a QualityConfig,
    findings: Findings,
    previous_ts: Option<i64>,
    previous_line: u64,
    seen_ts: HashSet<i64>,
    seen_rows: HashSet<RowKey>,
    gaps: BTreeMap<(i64, u64), Gap>,
    window: Vec<f64>,
    window_sum: f64,
    window_sq: f64,
    returns_total: u64,
    previous_price: Option<f64>,
}

impl<'a> Checker<'a> {
    fn new(path: String, config: &'a QualityConfig) -> Self {
        Self {
            config,
            findings: Findings::new(path, config),
            previous_ts: None,
            previous_line: 0,
            seen_ts: HashSet::new(),
            seen_rows: HashSet::new(),
            gaps: BTreeMap::new(),
            window: Vec::new(),
            window_sum: 0.0,
            window_sq: 0.0,
            returns_total: 0,
            previous_price: None,
        }
    }

    fn example(&self, check: &mut Vec<Example>, line: u64, detail: String) {
        if check.len() < self.config.max_examples {
            check.push(Example { line, detail });
        }
    }

    fn unparsable(&mut self, line: u64, detail: &str) {
        self.findings.parse.unparsable += 1;
        let mut examples = std::mem::take(&mut self.findings.parse.examples);
        self.example(&mut examples, line, detail.to_owned());
        self.findings.parse.examples = examples;
    }

    fn check_line(&mut self, line: &str, line_no: u64) {
        self.findings.parse.lines += 1;
        let value: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                self.unparsable(line_no, &format!("invalid JSON: {e}"));
                return;
            }
        };
        let Some(object) = value.as_object() else {
            self.unparsable(line_no, "not a JSON object");
            return;
        };
        if object.contains_key("fmt") {
            self.check_envelope(object, line_no);
            return;
        }
        match parse_row(object, true) {
            Ok((row, coerced, side)) => self.observe(row, side, coerced, line_no),
            Err(detail) => self.unparsable(line_no, &detail),
        }
    }

    fn check_envelope(&mut self, object: &Map<String, Value>, line_no: u64) {
        let rows = object
            .get("data")
            .and_then(|d| d.get("rows"))
            .and_then(Value::as_array);
        let Some(rows) = rows else {
            self.unparsable(line_no, "envelope without data.rows");
            return;
        };
        for value in rows {
            match value.as_object() {
                Some(row) => match parse_row(row, false) {
                    Ok((row, _, side)) => self.observe(row, side, false, line_no),
                    Err(detail) => self.unparsable(line_no, &detail),
                },
                None => self.unparsable(line_no, "envelope row is not an object"),
            }
        }
    }

    fn observe(&mut self, row: QRow, side: u8, coerced: bool, line_no: u64) {
        self.findings.rows += 1;
        self.findings.parse.parsed += 1;
        if coerced {
            self.findings.parse.coerced += 1;
        }
        if row.values.is_bar() {
            self.findings.bars += 1;
        } else {
            self.findings.ticks += 1;
        }
        self.findings.first_ts.get_or_insert(row.ts);
        self.findings.newest_ts = Some(
            self.findings
                .newest_ts
                .map_or(row.ts, |newest| newest.max(row.ts)),
        );

        // C2/C3: ordering, duplicates.
        if let Some(previous) = self.previous_ts {
            if row.ts < previous {
                self.findings.monotonic.reversals += 1;
                let mut examples = std::mem::take(&mut self.findings.monotonic.examples);
                self.example(
                    &mut examples,
                    line_no,
                    format!("ts {ts} after {previous}", ts = row.ts),
                );
                self.findings.monotonic.examples = examples;
            }
        }
        if self.seen_ts.len() < self.config.max_tracked {
            if !self.seen_ts.insert(row.ts) {
                self.findings.duplicates.duplicate_ts += 1;
                let mut examples = std::mem::take(&mut self.findings.duplicates.examples);
                self.example(&mut examples, line_no, format!("duplicate ts {}", row.ts));
                self.findings.duplicates.examples = examples;
            }
            let key = RowKey::of(&row, side);
            if !self.seen_rows.insert(key) {
                self.findings.duplicates.duplicate_rows += 1;
                let mut examples = std::mem::take(&mut self.findings.duplicates.examples);
                self.example(
                    &mut examples,
                    line_no,
                    format!("duplicate row at ts {}", row.ts),
                );
                self.findings.duplicates.examples = examples;
            }
        } else {
            self.findings.duplicates.truncated = true;
        }

        // C4: gaps.
        if let (Some(previous), Some(nominal)) = (self.previous_ts, self.findings.gaps.nominal_ms) {
            let delta = row.ts.saturating_sub(previous);
            let multiple = i128::from(self.config.gap_multiple);
            if i128::from(delta) > multiple * i128::from(nominal) {
                self.findings.gaps.gaps += 1;
                let gap = Gap {
                    from_ts: previous,
                    to_ts: row.ts,
                    delta_ms: delta,
                    from_line: self.previous_line,
                    to_line: line_no,
                };
                self.gaps.insert((delta, line_no), gap);
                if self.gaps.len() > 10 {
                    self.gaps.pop_first();
                }
            }
        }

        // C6/C7: values.
        self.check_values(&row, line_no);

        self.previous_ts = Some(row.ts);
        self.previous_line = line_no;
    }

    fn check_values(&mut self, row: &QRow, line_no: u64) {
        let mut schema_examples = std::mem::take(&mut self.findings.schema.examples);
        let mut outlier_examples = std::mem::take(&mut self.findings.outliers.examples);

        if row.ts < 0 {
            self.findings.schema.negative_ts += 1;
            self.example(
                &mut schema_examples,
                line_no,
                format!("negative ts {}", row.ts),
            );
        }
        for price in row.values.prices() {
            if price.is_nan() {
                continue;
            }
            if !price.is_finite() {
                self.findings.schema.non_finite += 1;
                self.example(&mut schema_examples, line_no, "non-finite price".to_owned());
            } else if price <= 0.0 {
                self.findings.outliers.non_positive_price += 1;
                self.example(
                    &mut outlier_examples,
                    line_no,
                    format!("non-positive price {price}"),
                );
            }
        }
        let size = row.values.size();
        if !size.is_finite() {
            self.findings.schema.non_finite += 1;
            self.example(&mut schema_examples, line_no, "non-finite size".to_owned());
        } else if size < 0.0 {
            self.findings.outliers.negative_size += 1;
            self.example(
                &mut outlier_examples,
                line_no,
                format!("negative size {size}"),
            );
        }
        if let Values::Bar {
            open,
            high,
            low,
            close,
            ..
        } = row.values
        {
            if high.is_finite() && open.is_finite() && close.is_finite() && high < open.max(close) {
                self.findings.schema.high_below_body += 1;
                self.example(
                    &mut schema_examples,
                    line_no,
                    format!("high {high} < max(open {open}, close {close})"),
                );
            }
            if low.is_finite() && open.is_finite() && close.is_finite() && low > open.min(close) {
                self.findings.schema.low_above_body += 1;
                self.example(
                    &mut schema_examples,
                    line_no,
                    format!("low {low} > min(open {open}, close {close})"),
                );
            }
        }
        self.check_jump(row.values.series_price(), line_no, &mut outlier_examples);

        self.findings.schema.examples = schema_examples;
        self.findings.outliers.examples = outlier_examples;
    }

    /// The trailing-window log-return rule (documented in the module
    /// docs): the return is judged against the previous window, then
    /// inserted.
    fn check_jump(&mut self, price: f64, line_no: u64, examples: &mut Vec<Example>) {
        let previous_price = self.previous_price.replace(price);
        let Some(previous_price) = previous_price else {
            return;
        };
        if !(price.is_finite() && previous_price.is_finite())
            || price <= 0.0
            || previous_price <= 0.0
        {
            return;
        }
        let r = (price / previous_price).ln();
        if !r.is_finite() {
            return;
        }
        let count = self.window.len();
        if count >= self.config.jump_window.max(1) {
            let n = count_f64(count);
            let mean = self.window_sum / n;
            let variance = (self.window_sq / n - mean * mean).max(0.0);
            let sigma = variance.sqrt();
            if sigma > 0.0 && (r - mean).abs() > self.config.sigma_mult * sigma {
                self.findings.outliers.jumps += 1;
                self.example(
                    examples,
                    line_no,
                    format!(
                        "log return {r:.6} is {z:.1} sigma (mean {mean:.6}, sigma {sigma:.6})",
                        z = (r - mean).abs() / sigma
                    ),
                );
            }
        }
        let cap = self.config.jump_window.max(1);
        if self.window.len() < cap {
            self.window.push(r);
        } else {
            let index = ring_index(self.returns_total, cap);
            if let Some(slot) = self.window.get_mut(index) {
                self.window_sum -= *slot;
                self.window_sq -= *slot * *slot;
                *slot = r;
            }
        }
        self.window_sum += r;
        self.window_sq += r * r;
        self.returns_total = self.returns_total.saturating_add(1);
    }

    fn finish(mut self) -> Findings {
        self.findings.gaps.largest = self.gaps.values().rev().copied().collect();
        self.findings.finish();
        self.findings
    }
}

fn count_f64(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Run every check over one file.
///
/// # Errors
///
/// Only I/O errors: hostile content is reported as findings.
pub fn check_path(path: &Path, config: &QualityConfig) -> Result<Findings, Error> {
    let file = std::fs::File::open(path)?;
    let reader = std::io::BufReader::new(file);
    Ok(check_reader(reader, path.display().to_string(), config))
}

/// Run every check over a reader (stdin, tests, decompressors).
#[must_use]
pub fn check_reader<R: BufRead>(mut reader: R, name: String, config: &QualityConfig) -> Findings {
    let mut checker = Checker::new(name, config);
    let mut line_no = 0_u64;
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => {
                // A partial read must be visible, never silent: the
                // findings cover only what was read and the file
                // quarantines.
                checker.findings.parse.io_errors =
                    checker.findings.parse.io_errors.saturating_add(1);
                break;
            }
        }
        line_no = line_no.saturating_add(1);
        let line = String::from_utf8_lossy(&buffer);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        checker.check_line(trimmed, line_no);
    }
    checker.finish()
}

// --- row parsing (lenient by design: the gate reports, never refuses) ---

fn field<'v>(object: &'v Map<String, Value>, names: &[&str]) -> Option<&'v Value> {
    names.iter().find_map(|name| object.get(*name))
}

fn as_number(value: &Value, name: &str, coerce: bool) -> Result<(f64, bool), String> {
    match value {
        Value::Number(n) => n
            .as_f64()
            .map(|v| (v, false))
            .ok_or_else(|| format!("{name} is not a number")),
        Value::String(s) if coerce => s
            .trim()
            .parse::<f64>()
            .map(|v| (v, true))
            .map_err(|_| format!("{name} string {s:?} is not numeric")),
        Value::String(s) => Err(format!("{name} is a string {s:?} (coercion disabled)")),
        other => Err(format!("{name} is {other}")),
    }
}

fn number_field(
    object: &Map<String, Value>,
    names: &[&str],
    coerce: bool,
) -> Result<(f64, bool), String> {
    let name = names.first().copied().unwrap_or("field");
    let value = field(object, names).ok_or_else(|| format!("missing {name}"))?;
    as_number(value, name, coerce)
}

#[allow(clippy::float_cmp)] // exact integral test is the intent
#[allow(clippy::cast_precision_loss)] // i64 bounds are powers of two, exact in f64
#[allow(clippy::cast_possible_truncation)] // range-checked integral conversion below
fn number_to_ts(value: &Value, coerce: bool) -> Result<i64, String> {
    match value {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Ok(i);
            }
            if let Some(u) = n.as_u64() {
                return i64::try_from(u).map_err(|_| "ts out of range".to_owned());
            }
            match n.as_f64() {
                Some(f) if f.fract() == 0.0 && f >= i64::MIN as f64 && f < i64::MAX as f64 => {
                    Ok(f as i64) // range-checked above; integral
                }
                _ => Err("ts is not an integer".to_owned()),
            }
        }
        Value::String(s) if coerce => s
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("ts string {s:?} is not an integer")),
        Value::String(s) => Err(format!("ts is a string {s:?} (coercion disabled)")),
        other => Err(format!("ts is {other}")),
    }
}

fn parse_side(object: &Map<String, Value>) -> Result<u8, String> {
    let value = object
        .get("side")
        .ok_or_else(|| "missing side".to_owned())?;
    let s = value
        .as_str()
        .ok_or_else(|| "side is not a string".to_owned())?;
    match s.to_ascii_lowercase().as_str() {
        "buy" | "b" => Ok(0),
        "sell" | "a" | "s" => Ok(1),
        other => Err(format!("unknown side {other:?}")),
    }
}

fn parse_row(object: &Map<String, Value>, coerce: bool) -> Result<(QRow, bool, u8), String> {
    let ts_value = field(object, &["ts_ms", "t", "time"]).ok_or_else(|| "missing ts".to_owned())?;
    let ts = number_to_ts(ts_value, coerce)?;
    let ts_coerced = matches!(ts_value, Value::String(_));

    let price = field(object, &["price", "px"]);
    let ohlc = field(object, &["open", "o"]).is_some()
        || field(object, &["high", "h"]).is_some()
        || field(object, &["low", "l"]).is_some()
        || field(object, &["close", "c"]).is_some();

    if price.is_some() && !ohlc {
        let (trade_price, c1) = number_field(object, &["price", "px"], coerce)?;
        let (trade_size, c2) = number_field(object, &["size", "sz"], coerce)?;
        let side = parse_side(object)?;
        Ok((
            QRow {
                ts,
                values: Values::Tick {
                    price: trade_price,
                    size: trade_size,
                },
            },
            c1 || c2 || ts_coerced,
            side,
        ))
    } else if ohlc {
        let (open, c1) = number_field(object, &["open", "o"], coerce)?;
        let (high, c2) = number_field(object, &["high", "h"], coerce)?;
        let (low, c3) = number_field(object, &["low", "l"], coerce)?;
        let (close, c4) = number_field(object, &["close", "c"], coerce)?;
        let (volume, c5) = number_field(object, &["volume", "v"], coerce)?;
        Ok((
            QRow {
                ts,
                values: Values::Bar {
                    open,
                    high,
                    low,
                    close,
                    volume,
                },
            },
            c1 || c2 || c3 || c4 || c5 || ts_coerced,
            0,
        ))
    } else {
        Err("unrecognized row shape (no OHLCV and no price/size)".to_owned())
    }
}

// --- report envelope ---

/// The configuration echoed in a report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportConfig {
    /// C4 nominal interval.
    pub nominal_ms: Option<i64>,
    /// C4 multiple.
    pub gap_multiple: u32,
    /// C5 threshold.
    pub stale_after_ms: i64,
    /// C5 reference time.
    pub now_ms: i64,
    /// C6 sigma multiple.
    pub sigma_mult: f64,
    /// C6 window.
    pub jump_window: usize,
}

impl From<&QualityConfig> for ReportConfig {
    fn from(config: &QualityConfig) -> Self {
        Self {
            nominal_ms: config.nominal_ms,
            gap_multiple: config.gap_multiple,
            stale_after_ms: config.stale_after_ms,
            now_ms: config.now_ms,
            sigma_mult: config.sigma_mult,
            jump_window: config.jump_window,
        }
    }
}

/// The report payload (the `data` of the envelope).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QualityReport {
    /// The configuration the report was produced with.
    pub config: ReportConfig,
    /// One entry per file.
    pub files: Vec<Findings>,
}

/// The report record: an estate.data v1 envelope with
/// `kind = bar-quality.report`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportRecord {
    /// Always [`FMT`].
    #[serde(rename = "fmt")]
    pub fmt: String,
    /// Always [`VER`].
    pub ver: u32,
    /// Always [`REPORT_KIND`].
    pub kind: String,
    /// RFC 3339 write time.
    pub updated_at: String,
    /// The report.
    pub data: QualityReport,
}

impl ReportRecord {
    /// Wrap a report in the envelope.
    #[must_use]
    pub fn new(report: QualityReport, updated_at: &str) -> Self {
        Self {
            fmt: FMT.to_owned(),
            ver: VER,
            kind: REPORT_KIND.to_owned(),
            updated_at: updated_at.to_owned(),
            data: report,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::{
        check_reader, parse_duration_ms, ring_index, QualityConfig, ReportRecord, Verdict,
    };
    use crate::interval::Interval;

    fn config() -> QualityConfig {
        QualityConfig {
            nominal_ms: Some(1_000),
            now_ms: 1_000_000,
            stale_after_ms: 60_000,
            jump_window: 64,
            ..QualityConfig::default()
        }
    }

    fn lines<T: AsRef<str>>(body: &[T]) -> String {
        let mut s = String::new();
        for line in body {
            s.push_str(line.as_ref());
            s.push('\n');
        }
        s
    }

    fn bar(ts: i64, close: f64) -> String {
        format!(
            r#"{{"ts_ms":{ts},"open":{close},"high":{close},"low":{close},"close":{close},"volume":1.0}}"#
        )
    }

    #[test]
    fn clean_tape_has_zero_findings() {
        let body: Vec<String> = (0..100).map(|i| bar(i * 1_000, 100.0)).collect();
        let refs: Vec<&str> = body.iter().map(String::as_str).collect();
        let findings = check_reader(lines(&refs).as_bytes(), "clean".to_owned(), &config());
        assert_eq!(findings.rows, 100);
        assert_eq!(findings.parse.unparsable, 0);
        assert_eq!(findings.monotonic.reversals, 0);
        assert_eq!(findings.duplicates.duplicate_ts, 0);
        assert_eq!(findings.gaps.gaps, 0);
        assert_eq!(findings.schema.high_below_body, 0);
        assert_eq!(findings.verdict, Verdict::Healthy);
    }

    #[test]
    fn each_corruption_fires_its_check() {
        let good = bar(0, 100.0);
        let cases: [(&str, Vec<String>); 6] = [
            ("duplicate ts", vec![bar(0, 100.0), bar(0, 100.0)]),
            ("reversal", vec![bar(1_000, 100.0), bar(0, 100.0)]),
            ("gap", vec![bar(0, 100.0), bar(50_000, 100.0)]),
            (
                "schema",
                vec![
                    r#"{"ts_ms":0,"open":2.0,"high":1.0,"low":0.5,"close":1.5,"volume":1.0}"#
                        .to_owned(),
                ],
            ),
            ("unparsable", vec![good.clone(), "{not json".to_owned()]),
            (
                "non-positive price",
                vec![
                    r#"{"ts_ms":0,"open":0.0,"high":1.0,"low":0.0,"close":0.0,"volume":1.0}"#
                        .to_owned(),
                ],
            ),
        ];
        for (name, body) in cases {
            let refs: Vec<&str> = body.iter().map(String::as_str).collect();
            let findings = check_reader(lines(&refs).as_bytes(), name.to_owned(), &config());
            assert_eq!(
                findings.verdict,
                Verdict::Quarantine,
                "case {name} should quarantine"
            );
        }
    }

    #[test]
    fn exact_duplicate_row_is_counted() {
        let row = bar(0, 100.0);
        let body = lines(&[row.as_str(), bar(1_000, 100.0).as_str(), row.as_str()]);
        let findings = check_reader(body.as_bytes(), "dup-row".to_owned(), &config());
        assert_eq!(findings.duplicates.duplicate_rows, 1);
        assert_eq!(findings.duplicates.duplicate_ts, 1);
    }

    #[test]
    fn string_numbers_are_coerced_and_reported() {
        let body = lines(&[r#"{"t":1000,"o":"1.0","h":"2.0","l":"0.5","c":"1.5","v":"3.0"}"#]);
        let findings = check_reader(body.as_bytes(), "legacy".to_owned(), &config());
        assert_eq!(findings.rows, 1);
        assert_eq!(findings.parse.coerced, 1);
        assert_eq!(findings.parse.unparsable, 0);
    }

    #[test]
    fn null_fields_are_unparsable_not_panics() {
        let body = lines(&[r#"{"E":1,"t":null,"o":null,"c":null,"h":null,"l":null,"v":null}"#]);
        let findings = check_reader(body.as_bytes(), "nulls".to_owned(), &config());
        assert_eq!(findings.parse.unparsable, 1);
    }

    #[test]
    fn invalid_utf8_is_a_finding_not_an_error() {
        let bytes = b"\xff\xfe{\"ts_ms\":0}\n{\"ts_ms\":1,\"px\":1.0,\"sz\":1.0,\"side\":\"B\"}\n";
        let findings = check_reader(&bytes[..], "hostile".to_owned(), &config());
        assert_eq!(findings.parse.unparsable, 1);
        assert_eq!(findings.rows, 1);
    }

    #[test]
    fn mid_stream_io_error_is_reported_and_quarantines() {
        struct Failing {
            served: bool,
        }
        impl std::io::Read for Failing {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.served {
                    return Err(std::io::Error::other("disk gone"));
                }
                self.served = true;
                let line = format!("{}\n", bar(0, 100.0));
                let bytes = line.as_bytes();
                let n = bytes.len().min(buf.len());
                buf[..n].copy_from_slice(&bytes[..n]);
                Ok(n)
            }
        }
        let reader = std::io::BufReader::new(Failing { served: false });
        let findings = check_reader(reader, "broken".to_owned(), &config());
        assert_eq!(findings.parse.io_errors, 1);
        assert_eq!(findings.rows, 1);
        assert_eq!(findings.verdict, Verdict::Quarantine);
    }

    #[test]
    fn stale_tail_is_flagged() {
        let body = lines(&[bar(0, 100.0)]);
        let findings = check_reader(body.as_bytes(), "stale".to_owned(), &config());
        assert!(findings.staleness.stale);
        assert_eq!(findings.staleness.newest_ts, Some(0));
    }

    #[test]
    fn jump_outlier_fires_after_warmup() {
        let mut body = Vec::new();
        for i in 0..200 {
            let price = if i % 2 == 0 { 100.0 } else { 101.0 };
            body.push(bar(i * 1_000, price));
        }
        body.push(bar(200_000, 1_000.0));
        let refs: Vec<&str> = body.iter().map(String::as_str).collect();
        let findings = check_reader(lines(&refs).as_bytes(), "jump".to_owned(), &config());
        assert_eq!(findings.outliers.jumps, 1);
    }

    #[test]
    fn duration_parser_covers_the_documented_units() {
        assert_eq!(parse_duration_ms("500ms"), Some(500));
        assert_eq!(parse_duration_ms("90s"), Some(90_000));
        assert_eq!(parse_duration_ms("24h"), Some(86_400_000));
        assert_eq!(parse_duration_ms("7d"), Some(604_800_000));
        assert_eq!(parse_duration_ms("1x"), None);
        assert_eq!(parse_duration_ms(""), None);
    }

    #[test]
    fn ring_index_stays_below_cap() {
        for cap in 1..=10 {
            for counter in 0..100 {
                assert!(ring_index(counter, cap) < cap);
            }
        }
    }

    #[test]
    fn report_roundtrips_through_the_envelope() {
        let body = lines(&[bar(0, 100.0), bar(0, 100.0)]);
        let findings = check_reader(body.as_bytes(), "f".to_owned(), &config());
        let report = super::QualityReport {
            config: (&config()).into(),
            files: vec![findings],
        };
        let record = ReportRecord::new(report, "2026-12-12T00:00:00Z");
        let json = serde_json::to_string(&record).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["fmt"], "estate.data");
        assert_eq!(value["ver"], 1);
        assert_eq!(value["kind"], "bar-quality.report");
        let back: ReportRecord = serde_json::from_value(value).unwrap();
        assert_eq!(back, record);
    }

    #[test]
    fn check_path_reads_a_real_file_and_missing_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tape.jsonl");
        std::fs::write(&path, lines(&[bar(0, 100.0)])).unwrap();
        let findings = super::check_path(&path, &config()).unwrap();
        assert_eq!(findings.rows, 1);
        assert!(findings.path.ends_with("tape.jsonl"));
        assert!(super::check_path(std::path::Path::new("/nonexistent/q"), &config()).is_err());
    }

    #[test]
    fn envelope_records_are_read_through_data_rows() {
        use crate::{Bar, Interval, Provenance, Record, Row, SeriesSpec};
        let spec = SeriesSpec::new("BTC", Interval::H1).unwrap();
        let provenance = Provenance::new("hyperliquid", 0).unwrap();
        let row = Row::Bar(Bar::new(0, 1.0, 2.0, 0.5, 1.5, 1.0).unwrap());
        let record = Record::new(&spec, &provenance, vec![row], "2026-12-12T00:00:00Z").unwrap();
        let body = lines(&[serde_json::to_string(&record).unwrap()]);
        let findings = check_reader(body.as_bytes(), "env".to_owned(), &config());
        assert_eq!(findings.rows, 1);
        assert_eq!(findings.parse.unparsable, 0);

        let broken = [
            r#"{"fmt":"estate.data","ver":1,"kind":"bar-store.BTC.1h","updated_at":"x","data":{}}"#,
            r#"{"fmt":"estate.data","ver":1,"kind":"bar-store.BTC.1h","updated_at":"x","data":{"rows":[[]]}}"#,
            r#"{"fmt":"estate.data","ver":1,"kind":"bar-store.BTC.1h","updated_at":"x","data":{"rows":[{"t":"nope"}]}}"#,
        ];
        let findings = check_reader(lines(&broken).as_bytes(), "bad-env".to_owned(), &config());
        assert_eq!(findings.parse.unparsable, 3);
    }

    #[test]
    fn schema_and_outlier_variants_each_count() {
        let body = lines(&[
            r#"{"ts_ms":-5,"open":1.0,"high":2.0,"low":0.5,"close":1.5,"volume":1.0}"#,
            r#"{"ts_ms":0,"open":1.0,"high":2.0,"low":2.0,"close":1.5,"volume":1.0}"#,
            r#"{"ts_ms":1,"open":"1e999","high":2.0,"low":0.5,"close":1.5,"volume":1.0}"#,
            r#"{"ts_ms":2,"px":1.0,"sz":-2.0,"side":"B"}"#,
            r#"{"ts_ms":3,"px":1.0,"sz":1.0,"side":"B"}"#,
            r#"{"ts_ms":4,"px":0.0,"sz":1.0,"side":"B"}"#,
        ]);
        let findings = check_reader(body.as_bytes(), "variants".to_owned(), &config());
        assert_eq!(findings.schema.negative_ts, 1);
        assert_eq!(findings.schema.low_above_body, 1);
        assert_eq!(findings.schema.non_finite, 1);
        assert_eq!(findings.outliers.negative_size, 1);
        assert_eq!(findings.outliers.non_positive_price, 1);
        assert_eq!(findings.rows, 6);
    }

    #[test]
    fn timestamp_forms_are_handled_or_refused() {
        let body = lines(&[
            r#"{"ts_ms":1.5,"o":1.0,"h":2.0,"l":0.5,"c":1.5,"v":1.0}"#,
            r#"{"ts_ms":"123","o":1.0,"h":2.0,"l":0.5,"c":1.5,"v":1.0}"#,
            r#"{"ts_ms":18446744073709551615,"o":1.0,"h":2.0,"l":0.5,"c":1.5,"v":1.0}"#,
            r#"{"ts_ms":1e3,"o":1.0,"h":2.0,"l":0.5,"c":1.5,"v":1.0}"#,
        ]);
        let findings = check_reader(body.as_bytes(), "ts".to_owned(), &config());
        assert_eq!(findings.parse.unparsable, 2);
        assert_eq!(findings.rows, 2);
        assert_eq!(findings.parse.coerced, 1);
        assert_eq!(findings.newest_ts, Some(1_000));
    }

    #[test]
    fn side_and_shape_errors_are_unparsable() {
        let body = lines(&[
            r#"{"ts_ms":0,"px":1.0,"sz":1.0}"#,
            r#"{"ts_ms":0,"px":1.0,"sz":1.0,"side":5}"#,
            r#"{"ts_ms":0,"px":1.0,"sz":1.0,"side":"X"}"#,
            r#"{"ts_ms":0,"foo":1}"#,
            r#"{"ts_ms":0,"px":1.0,"sz":1.0,"side":"S"}"#,
        ]);
        let findings = check_reader(body.as_bytes(), "side".to_owned(), &config());
        assert_eq!(findings.parse.unparsable, 4);
        assert_eq!(findings.ticks, 1);
    }

    #[test]
    fn non_object_json_is_unparsable() {
        let body = lines(&["[1,2]", "42", "\"str\""]);
        let findings = check_reader(body.as_bytes(), "shapes".to_owned(), &config());
        assert_eq!(findings.parse.unparsable, 3);
    }

    #[test]
    fn tracking_cap_reports_truncated() {
        let cap = QualityConfig {
            max_tracked: 1,
            ..config()
        };
        let body = lines(&[bar(0, 100.0), bar(1_000, 100.0), bar(2_000, 100.0)]);
        let findings = check_reader(body.as_bytes(), "cap".to_owned(), &cap);
        assert!(findings.duplicates.truncated);
    }

    #[test]
    fn only_the_ten_largest_gaps_are_kept() {
        let mut body = Vec::new();
        for i in 0..12 {
            body.push(bar(i64::from(i) * 100_000, 100.0));
        }
        let findings = check_reader(
            lines(&body).as_bytes(),
            "gaps".to_owned(),
            &QualityConfig {
                nominal_ms: Some(1_000),
                ..config()
            },
        );
        assert_eq!(findings.gaps.gaps, 11);
        assert_eq!(findings.gaps.largest.len(), 10);
        assert_eq!(findings.gaps.largest[0].delta_ms, 100_000);
    }

    #[test]
    fn verdict_strings_and_interval_helpers() {
        assert_eq!(Verdict::Healthy.as_str(), "healthy");
        assert_eq!(Verdict::Quarantine.as_str(), "quarantine");
        assert_eq!(QualityConfig::nominal_for(Interval::M1), Some(60_000));
        assert_eq!(QualityConfig::nominal_for(Interval::Tick), None);
        assert_eq!(parse_duration_ms("30m"), Some(1_800_000));
        assert!(super::system_now_ms() > 0);
    }
}

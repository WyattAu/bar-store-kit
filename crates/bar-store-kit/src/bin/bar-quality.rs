//! `bar-quality`: the data-quality gate CLI.
//!
//! ```text
//! bar-quality <path>... [--interval 1s] [--stale-after 24h] [--json out]
//!             [--now-ms N] [--gap-multiple N] [--sigma N]
//! ```
//!
//! One `-` path reads standard input (so `zstd -dc tape.zst | bar-quality
//! -` works on rotated captures without a compression dependency). The
//! per-file table goes to stdout; `--json out` writes the estate.data
//! envelope (`kind = bar-quality.report`). Exit codes: 0 all healthy,
//! 1 any quarantine, 2 usage or I/O error.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use bar_store_kit::{
    check_path, check_reader, now_rfc3339, parse_duration_ms, system_now_ms, Findings, Interval,
    QualityConfig, QualityReport, ReportConfig, ReportRecord, Verdict,
};

struct Args {
    paths: Vec<String>,
    interval: Option<Interval>,
    stale_after_ms: Option<i64>,
    json: Option<PathBuf>,
    now_ms: Option<i64>,
    gap_multiple: Option<u32>,
    sigma: Option<f64>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        paths: Vec::new(),
        interval: None,
        stale_after_ms: None,
        json: None,
        now_ms: None,
        gap_multiple: None,
        sigma: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--interval" => {
                let v = value("--interval")?;
                args.interval =
                    Some(Interval::parse(&v).ok_or_else(|| format!("unknown interval {v:?}"))?);
            }
            "--stale-after" => {
                let v = value("--stale-after")?;
                args.stale_after_ms =
                    Some(parse_duration_ms(&v).ok_or_else(|| format!("bad duration {v:?}"))?);
            }
            "--json" => args.json = Some(PathBuf::from(value("--json")?)),
            "--now-ms" => {
                let v = value("--now-ms")?;
                args.now_ms = Some(v.parse().map_err(|_| format!("bad --now-ms {v:?}"))?);
            }
            "--gap-multiple" => {
                let v = value("--gap-multiple")?;
                args.gap_multiple =
                    Some(v.parse().map_err(|_| format!("bad --gap-multiple {v:?}"))?);
            }
            "--sigma" => {
                let v = value("--sigma")?;
                args.sigma = Some(v.parse().map_err(|_| format!("bad --sigma {v:?}"))?);
            }
            "-h" | "--help" => {
                println!(
                    "usage: bar-quality <path>... [--interval 1s] [--stale-after 24h] [--json out]\n\
                     \x20      [--now-ms N] [--gap-multiple N] [--sigma N]\n\
                     one `-` path reads stdin; exit 0 healthy, 1 quarantine, 2 error"
                );
                std::process::exit(0);
            }
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("unknown flag {other}"));
            }
            path => args.paths.push(path.to_owned()),
        }
    }
    if args.paths.is_empty() {
        return Err("no paths (pass files, or `-` for stdin)".to_owned());
    }
    Ok(args)
}

fn config(args: &Args) -> QualityConfig {
    let mut config = QualityConfig {
        now_ms: args.now_ms.unwrap_or_else(system_now_ms),
        ..QualityConfig::default()
    };
    if let Some(interval) = args.interval {
        config.nominal_ms = interval.duration_ms();
    }
    if let Some(stale) = args.stale_after_ms {
        config.stale_after_ms = stale;
    }
    if let Some(multiple) = args.gap_multiple {
        config.gap_multiple = multiple;
    }
    if let Some(sigma) = args.sigma {
        config.sigma_mult = sigma;
    }
    config
}

fn print_table(files: &[Findings]) {
    println!(
        "{:<44} {:>10} {:>7} {:>7} {:>7} {:>7} {:>7} {:>6} {:>7} {:>7}  verdict",
        "file", "rows", "C1", "C2", "C3ts", "C3row", "C4", "C5", "C6", "C7"
    );
    for f in files {
        let c6 = f.outliers.non_positive_price + f.outliers.negative_size + f.outliers.jumps;
        let c7 = f.schema.high_below_body
            + f.schema.low_above_body
            + f.schema.non_finite
            + f.schema.negative_ts;
        let stale = if f.staleness.newest_ts.is_none() {
            "-"
        } else if f.staleness.stale {
            "stale"
        } else {
            "fresh"
        };
        println!(
            "{:<44} {:>10} {:>7} {:>7} {:>7} {:>7} {:>7} {:>6} {:>7} {:>7}  {}",
            f.path,
            f.rows,
            f.parse.unparsable,
            f.monotonic.reversals,
            f.duplicates.duplicate_ts,
            f.duplicates.duplicate_rows,
            f.gaps.gaps,
            stale,
            c6,
            c7,
            f.verdict.as_str().to_uppercase()
        );
    }
}

fn print_details(files: &[Findings]) {
    for f in files {
        if f.verdict == Verdict::Healthy {
            continue;
        }
        println!("\n{}:", f.path);
        for example in &f.parse.examples {
            println!("  C1 line {}: {}", example.line, example.detail);
        }
        for example in &f.monotonic.examples {
            println!("  C2 line {}: {}", example.line, example.detail);
        }
        for example in &f.duplicates.examples {
            println!("  C3 line {}: {}", example.line, example.detail);
        }
        for gap in f.gaps.largest.iter().take(3) {
            println!(
                "  C4 gap {} ms (lines {} -> {})",
                gap.delta_ms, gap.from_line, gap.to_line
            );
        }
        for example in &f.outliers.examples {
            println!("  C6 line {}: {}", example.line, example.detail);
        }
        for example in &f.schema.examples {
            println!("  C7 line {}: {}", example.line, example.detail);
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let args = parse_args()?;
    let config = config(&args);
    let mut files = Vec::with_capacity(args.paths.len());
    let mut stdin_used = false;
    for path in &args.paths {
        if path == "-" {
            if stdin_used {
                return Err("stdin (`-`) can be read once".to_owned());
            }
            stdin_used = true;
            let stdin = std::io::stdin();
            files.push(check_reader(stdin.lock(), "<stdin>".to_owned(), &config));
        } else {
            files.push(
                check_path(std::path::Path::new(path), &config)
                    .map_err(|e| format!("{path}: {e}"))?,
            );
        }
    }
    print_table(&files);
    print_details(&files);
    if let Some(out) = &args.json {
        let updated_at = now_rfc3339().map_err(|e| e.to_string())?;
        let report = QualityReport {
            config: ReportConfig::from(&config),
            files: files.clone(),
        };
        let record = ReportRecord::new(report, &updated_at);
        let mut body = serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?;
        body.push(b'\n');
        let mut file = std::fs::File::create(out).map_err(|e| format!("{}: {e}", out.display()))?;
        file.write_all(&body)
            .map_err(|e| format!("{}: {e}", out.display()))?;
        println!("\nreport written to {}", out.display());
    }
    let quarantined = files.iter().any(|f| f.verdict == Verdict::Quarantine);
    Ok(if quarantined {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(message) => {
            eprintln!("bar-quality: {message}");
            ExitCode::from(2)
        }
    }
}

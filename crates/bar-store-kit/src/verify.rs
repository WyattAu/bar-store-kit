//! Kani verification harnesses (A3 proof tier, model checking).
//!
//! Bounded integer harnesses over the two pieces of decision math this
//! crate owns:
//!
//! - the ordering rule ([`check_next`]): for every pair of `i64`
//!   timestamps the result is `Ok` exactly when the sequence is strictly
//!   increasing, and each refusal is the documented variant;
//! - the RFC 3339 civil-date arithmetic ([`civil_from_days`] /
//!   [`days_from_civil`]) round-trips over the whole documented day
//!   range, and the clock fields derived from a millisecond remainder
//!   stay in range.
//!
//! What is NOT claimed here: the f64 value contract (`Bar`/`Tick`
//! validation) is not model-checked - kani 0.67's CBMC backend has no
//! usable symbolic floating-point support. That contract is carried by
//! the proptest tier (`tests/props.rs`) and the per-rule unit tests.
//! Verified with cargo-kani 0.67.0; rerun via `cargo kani
//! --all-features` from the crate directory.

use crate::envelope::check_next;
use crate::error::Error;
use crate::time::{civil_from_days, clock_parts, days_from_civil, MS_PER_DAY};

/// The ordering rule is total and exact on the full `i64` domain: `Ok`
/// iff the sequence is strictly increasing, with duplicates and
/// reversals mapped to their own variants.
#[kani::proof]
fn check_next_is_exactly_strictly_increasing() {
    let has_previous: bool = kani::any();
    let previous: i64 = kani::any();
    let ts: i64 = kani::any();
    let p = if has_previous { Some(previous) } else { None };
    let result = check_next(p, ts);
    if has_previous {
        assert_eq!(result.is_ok(), ts > previous);
        if ts == previous {
            assert!(matches!(
                result,
                Err(Error::DuplicateTimestamp { ts_ms }) if ts_ms == ts
            ));
        } else if ts < previous {
            assert!(matches!(
                result,
                Err(Error::NotMonotonic { previous: p, found: f }) if p == previous && f == ts
            ));
        }
    } else {
        assert!(result.is_ok());
    }
}

/// Days-to-civil-to-days is the identity over 1970-01-01..=9999-12-31
/// (the documented timestamp range of the store).
#[kani::proof]
fn civil_days_roundtrip_bounded() {
    let days: i64 = kani::any();
    kani::assume((0..=2_932_896).contains(&days));
    let (y, m, d) = civil_from_days(days);
    assert_eq!(days_from_civil(y, m, d), days);
}

/// Clock fields from any millisecond remainder in one day are in range.
#[kani::proof]
fn clock_parts_are_in_range() {
    let rem: i64 = kani::any();
    kani::assume((0..MS_PER_DAY).contains(&rem));
    let (hh, mm, ss) = clock_parts(rem);
    assert!((0..24).contains(&hh));
    assert!((0..60).contains(&mm));
    assert!((0..60).contains(&ss));
}

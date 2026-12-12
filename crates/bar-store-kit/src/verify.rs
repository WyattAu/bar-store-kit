//! Kani verification harnesses (A3 proof tier, model checking).
//!
//! Bounded integer harnesses over the pieces of decision math this
//! crate owns:
//!
//! - the ordering rule ([`check_next`]): for every pair of `i64`
//!   timestamps the result is `Ok` exactly when the sequence is strictly
//!   increasing, and each refusal is the documented variant;
//! - the RFC 3339 civil-date arithmetic ([`civil_from_days`] /
//!   [`days_from_civil`]) round-trips over the whole documented day
//!   range, and the clock fields derived from a millisecond remainder
//!   stay in range;
//! - the quality gate's trailing-window ring index is in bounds
//!   (`ring_index < cap`) for a symbolic counter at the boundary
//!   capacities;
//! - the SHA-256 padding is block-aligned for every buffered length.
//!
//! What is NOT claimed here: the f64 value contract (`Bar`/`Tick`
//! validation) is not model-checked - kani 0.67's CBMC backend has no
//! usable symbolic floating-point support. That contract is carried by
//! the proptest tier (`tests/props.rs`) and the per-rule unit tests. The
//! SHA-256 streaming equivalence (incremental updates equal a one-shot
//! digest) is also not model-checked: CBMC unwinds the update loop
//! unboundedly on a symbolic split point, so the property is carried by
//! the unit test at every chunk size and by the NIST vectors.
//! Verified with cargo-kani 0.67.0; rerun via `cargo kani
//! --all-features` from the crate directory.

use crate::envelope::check_next;
use crate::error::Error;
use crate::hash::padding_zeros;
use crate::quality::ring_index;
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

/// The quality gate's trailing-window ring index is always a valid slot:
/// for a symbolic counter and the boundary capacities, `ring_index < cap`.
/// Cap is kept concrete here: CBMC does not scale on division by a
/// symbolic divisor, and the identity `x % n < n` needs only `n >= 1`
/// (enforced inside [`ring_index`]).
#[kani::proof]
fn ring_index_is_in_bounds() {
    let counter: u64 = kani::any();
    assert!(ring_index(counter, 1) < 1);
    assert!(ring_index(counter, 2) < 2);
    assert!(ring_index(counter, 4096) < 4096);
}

/// SHA-256 padding is block-aligned for every buffered length: the
/// documented off-by-one class of digest bugs cannot occur.
#[kani::proof]
fn sha256_padding_is_block_aligned() {
    let buffered: usize = kani::any();
    kani::assume(buffered < 64);
    let zeros = padding_zeros(buffered);
    assert!(zeros < 64);
    assert_eq!((buffered + 1 + zeros + 8) % 64, 0);
}

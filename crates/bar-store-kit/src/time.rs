//! RFC 3339 UTC timestamp formatting from Unix milliseconds.
//!
//! No date crate: the civil-date arithmetic is the classic
//! days-from-civil / civil-from-days pair (Howard Hinnant's algorithms),
//! bounded and model-checked by the kani harnesses in
//! [`crate::verify`]. The documented range is milliseconds
//! `0..` up to year 9999; anything outside returns `None`.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::Error;

// units-kit consts are u64; MS_PER_DAY stays i64 to match the crate's
// millisecond-domain types (exact: 86_400_000 fits i64).
#[allow(clippy::cast_possible_wrap)]
pub(crate) const MS_PER_DAY: i64 =
    (units::time::SECS_PER_DAY * units::time::MILLIS_PER_SECOND) as i64;
const MAX_YEAR: i64 = 9999;

/// Days since 1970-01-01 to a proleptic Gregorian (year, month, day).
#[must_use]
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

/// Inverse of [`civil_from_days`].
#[must_use]
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

/// Format Unix milliseconds as `YYYY-MM-DDTHH:MM:SSZ`.
///
/// Sub-second precision is dropped (the estate.data `updated_at`
/// convention). Returns `None` for negative input or years past 9999.
#[must_use]
pub fn rfc3339_from_unix_ms(ms: i64) -> Option<String> {
    if ms < 0 {
        return None;
    }
    let days = ms / MS_PER_DAY;
    let rem = ms % MS_PER_DAY;
    let (y, mo, d) = civil_from_days(days);
    if y > MAX_YEAR {
        return None;
    }
    let (hh, mm, ss) = clock_parts(rem);
    Some(format!("{y:04}-{mo:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z"))
}

/// Split a millisecond remainder within one day into (hours, minutes,
/// seconds). The kani harness `clock_parts_are_in_range` proves the
/// ranges for every remainder in `0..MS_PER_DAY`.
#[must_use]
pub(crate) fn clock_parts(rem: i64) -> (i64, i64, i64) {
    (rem / 3_600_000, (rem / 60_000) % 60, (rem / 1_000) % 60)
}

/// The current time as an RFC 3339 UTC string.
///
/// # Errors
///
/// [`Error::Clock`] when the system clock is before the Unix epoch or
/// outside the documented range.
pub fn now_rfc3339() -> Result<String, Error> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Clock)?
        .as_millis();
    let ms = i64::try_from(ms).map_err(|_| Error::Clock)?;
    rfc3339_from_unix_ms(ms).ok_or(Error::Clock)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{civil_from_days, days_from_civil, rfc3339_from_unix_ms};

    #[test]
    fn epoch_and_known_dates() {
        assert_eq!(rfc3339_from_unix_ms(0).unwrap(), "1970-01-01T00:00:00Z");
        assert_eq!(
            rfc3339_from_unix_ms(1_704_067_200_000).unwrap(),
            "2024-01-01T00:00:00Z"
        );
        // leap day
        assert_eq!(
            rfc3339_from_unix_ms(1_709_164_800_000).unwrap(),
            "2024-02-29T00:00:00Z"
        );
        assert_eq!(rfc3339_from_unix_ms(-1), None);
    }

    #[test]
    fn civil_roundtrip_on_samples() {
        for days in [0, 1, 364, 365, 719_468, 20_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
        }
    }
}

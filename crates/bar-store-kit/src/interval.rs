//! Sampling intervals for a stored series.
//!
//! `Tick` is the event tape (one row per trade); every other interval is
//! a bar duration. The string forms are the on-disk forms used in the
//! envelope `kind` and in the payload.

use core::fmt;
use core::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::Error;

/// The sampling interval of a series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Interval {
    /// Event tape: one row per trade.
    #[serde(rename = "tick")]
    Tick,
    /// One-second bars.
    #[serde(rename = "1s")]
    S1,
    /// One-minute bars.
    #[serde(rename = "1m")]
    M1,
    /// Five-minute bars.
    #[serde(rename = "5m")]
    M5,
    /// Fifteen-minute bars.
    #[serde(rename = "15m")]
    M15,
    /// One-hour bars.
    #[serde(rename = "1h")]
    H1,
    /// Four-hour bars.
    #[serde(rename = "4h")]
    H4,
    /// One-day bars.
    #[serde(rename = "1d")]
    D1,
}

impl Interval {
    /// Every interval this version knows.
    pub const ALL: [Self; 8] = [
        Self::Tick,
        Self::S1,
        Self::M1,
        Self::M5,
        Self::M15,
        Self::H1,
        Self::H4,
        Self::D1,
    ];

    /// The on-disk string form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tick => "tick",
            Self::S1 => "1s",
            Self::M1 => "1m",
            Self::M5 => "5m",
            Self::M15 => "15m",
            Self::H1 => "1h",
            Self::H4 => "4h",
            Self::D1 => "1d",
        }
    }

    /// Parse the on-disk string form.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "tick" => Some(Self::Tick),
            "1s" => Some(Self::S1),
            "1m" => Some(Self::M1),
            "5m" => Some(Self::M5),
            "15m" => Some(Self::M15),
            "1h" => Some(Self::H1),
            "4h" => Some(Self::H4),
            "1d" => Some(Self::D1),
            _ => None,
        }
    }

    /// True for the event tape (tick rows); false for bar intervals.
    #[must_use]
    pub const fn is_tick(self) -> bool {
        matches!(self, Self::Tick)
    }

    /// The nominal duration in milliseconds, or `None` for the tick tape.
    #[must_use]
    pub const fn duration_ms(self) -> Option<i64> {
        match self {
            Self::Tick => None,
            Self::S1 => Some(1_000),
            Self::M1 => Some(60_000),
            Self::M5 => Some(300_000),
            Self::M15 => Some(900_000),
            Self::H1 => Some(3_600_000),
            Self::H4 => Some(14_400_000),
            Self::D1 => Some(crate::time::MS_PER_DAY),
        }
    }
}

impl fmt::Display for Interval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Interval {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| Error::UnknownInterval(s.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::Interval;

    #[test]
    fn serde_matches_as_str_for_every_interval() {
        for i in Interval::ALL {
            let json = serde_json::to_string(&i).unwrap();
            assert_eq!(json, format!("\"{}\"", i.as_str()));
            let back: Interval = serde_json::from_str(&json).unwrap();
            assert_eq!(back, i);
            assert_eq!(Interval::parse(i.as_str()), Some(i));
        }
    }

    #[test]
    fn unknown_interval_is_refused() {
        assert_eq!(Interval::parse("2h"), None);
        assert!(Interval::parse("").is_none());
    }

    #[test]
    fn durations_are_ordered_and_tick_has_none() {
        assert_eq!(Interval::Tick.duration_ms(), None);
        assert_eq!(Interval::S1.duration_ms(), Some(1_000));
        assert_eq!(Interval::D1.duration_ms(), Some(crate::time::MS_PER_DAY));
    }
}

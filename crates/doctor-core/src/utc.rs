//! Calendar times in UTC, for the times the doctor prints: when a
//! snapshot was recorded and a report made, and file modification times.

use std::time::{SystemTime, UNIX_EPOCH};

/// A moment as a UTC calendar date and time of day, to the second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Utc {
    /// The year (proleptic Gregorian).
    pub year: i64,
    /// 1 to 12.
    pub month: u32,
    /// 1 to 31.
    pub day: u32,
    /// 0 to 23.
    pub hour: u32,
    /// 0 to 59.
    pub minute: u32,
    /// 0 to 59.
    pub second: u32,
}

impl Utc {
    /// The moment `seconds` after the Unix epoch (negative: before it).
    pub fn from_unix(seconds: i64) -> Utc {
        let days = seconds.div_euclid(86_400);
        let of_day = seconds.rem_euclid(86_400) as u32;
        // Howard Hinnant's days-to-civil algorithm.
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let year = yoe + era * 400 + i64::from(month <= 2);
        Utc {
            year,
            month,
            day,
            hour: of_day / 3600,
            minute: of_day / 60 % 60,
            second: of_day % 60,
        }
    }

    /// A system time, truncated to the second.
    pub fn from_system(time: SystemTime) -> Utc {
        let seconds = match time.duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
            Err(before) => {
                let d = before.duration();
                let whole = i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
                // 1.5 s before the epoch is in the second that starts 2 s before it.
                -whole - i64::from(d.subsec_nanos() > 0)
            }
        };
        Utc::from_unix(seconds)
    }

    /// RFC 3339 to the second: `2026-12-03T14:22:10Z`.
    pub fn rfc3339(&self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    /// Date and time to the minute: `2026-12-03 14:22`.
    pub fn to_minute(&self) -> String {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_moments() {
        assert_eq!(Utc::from_unix(0).rfc3339(), "1970-01-01T00:00:00Z");
        assert_eq!(
            Utc::from_unix(951_782_400).rfc3339(),
            "2000-02-29T00:00:00Z"
        );
        assert_eq!(
            Utc::from_unix(1_796_307_730).rfc3339(),
            "2026-12-03T14:22:10Z"
        );
        assert_eq!(Utc::from_unix(-1).rfc3339(), "1969-12-31T23:59:59Z");
        assert_eq!(
            Utc::from_unix(4_102_444_799).to_minute(),
            "2099-12-31 23:59"
        );
        let before = UNIX_EPOCH - std::time::Duration::from_millis(1500);
        assert_eq!(Utc::from_system(before).rfc3339(), "1969-12-31T23:59:58Z");
    }

    #[test]
    fn a_system_time_after_the_epoch() {
        let time = UNIX_EPOCH + std::time::Duration::from_millis(951_782_400_750);
        assert_eq!(Utc::from_system(time).rfc3339(), "2000-02-29T00:00:00Z");
    }
}

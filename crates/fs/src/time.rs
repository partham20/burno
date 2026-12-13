//! UTC timestamps for directory records and volume descriptors (no external date crate).

use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub min: u8,
    pub sec: u8,
}

impl DateTime {
    /// Seconds since 1970-01-01 UTC (negative values clamp to the epoch).
    pub fn from_unix(secs: i64) -> Self {
        let secs = secs.max(0);
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        // Howard Hinnant's civil_from_days.
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
        DateTime {
            year: y as u16,
            month: m as u8,
            day: d as u8,
            hour: (rem / 3600) as u8,
            min: (rem / 60 % 60) as u8,
            sec: (rem % 60) as u8,
        }
    }

    pub fn from_system(t: SystemTime) -> Self {
        Self::from_unix(t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0))
    }

    pub fn now() -> Self {
        Self::from_system(SystemTime::now())
    }

    /// 7-byte directory record date (years since 1900, …, GMT offset 0).
    pub fn dir_bytes(&self) -> [u8; 7] {
        let y = self.year.clamp(1900, 2155) - 1900;
        [y as u8, self.month, self.day, self.hour, self.min, self.sec, 0]
    }

    pub fn from_dir_bytes(b: &[u8]) -> Self {
        DateTime { year: 1900 + b[0] as u16, month: b[1], day: b[2], hour: b[3], min: b[4], sec: b[5] }
    }

    /// 17-byte volume descriptor date "YYYYMMDDHHMMSScc" + GMT offset.
    pub fn vd_bytes(&self) -> [u8; 17] {
        let s = format!(
            "{:04}{:02}{:02}{:02}{:02}{:02}00",
            self.year.min(9999),
            self.month,
            self.day,
            self.hour,
            self.min,
            self.sec
        );
        let mut b = [0u8; 17];
        b[..16].copy_from_slice(s.as_bytes());
        b
    }

    /// Unset volume descriptor date ("0000000000000000", offset 0).
    pub fn vd_unset() -> [u8; 17] {
        let mut b = [b'0'; 17];
        b[16] = 0;
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil() {
        assert_eq!(DateTime::from_unix(0), DateTime { year: 1970, month: 1, day: 1, ..Default::default() });
        // 2024-02-29 12:34:56 UTC
        let t = DateTime::from_unix(1_709_210_096);
        assert_eq!(t, DateTime { year: 2024, month: 2, day: 29, hour: 12, min: 34, sec: 56 });
        assert_eq!(&t.vd_bytes()[..16], b"2024022912345600");
        assert_eq!(t.dir_bytes(), [124, 2, 29, 12, 34, 56, 0]);
        assert_eq!(DateTime::from_dir_bytes(&t.dir_bytes()), t);
    }
}

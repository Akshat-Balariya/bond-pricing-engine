//! CONTRACT (frozen signatures; owner: agent "core-dates").
//! Proleptic Gregorian civil dates stored as days since 1970-01-01. Must be branch-light
//! (use Howard Hinnant's days_from_civil / civil_from_days algorithms), no external deps.

use std::fmt;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Date(pub i32);

/// Days since 1970-01-01 for a (validated) civil date (Hinnant's `days_from_civil`).
#[inline]
fn days_from_civil(y: i32, m: u32, d: u32) -> i32 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400; // [0, 399]
    let mp = i64::from((m + 9) % 12); // March = 0
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    (era * 146_097 + doe - 719_468) as i32
}

// Neri & Schneider, "Euclidean affine functions and their application to calendar algorithms"
// (2022): days -> civil with only multiplications, shifts and divisions by constants, on u32.
// The epoch is shifted by NS_S 400-year eras so the day count is non-negative; valid while
// 4 * (z + NS_K) + 3 fits in u32, i.e. z in [NS_MIN, NS_MAX] (about years -600,000 to
// +2,300,000), which covers every date the engine accepts. Outside it, Hinnant's i64 version.
const NS_S: u32 = 1500;
const NS_K: u32 = 719_468 + 146_097 * NS_S;
const NS_L: i32 = 400 * NS_S as i32;
pub(crate) const NS_MIN: i32 = -(NS_K as i32);
pub(crate) const NS_MAX: i32 = ((u32::MAX - 3) / 4 - NS_K) as i32;

/// Civil date for days since 1970-01-01.
#[inline]
fn civil_from_days(z: i32) -> (i32, u32, u32) {
    if !(NS_MIN..=NS_MAX).contains(&z) {
        return civil_from_days_hinnant(z);
    }
    let n = (z + NS_MIN.wrapping_neg()) as u32; // z + NS_K, in [0, 2^30)
    let n1 = 4 * n + 3;
    let c = n1 / 146_097; // century
    let nc = n1 % 146_097 / 4; // day of century
    let n2 = 4 * nc + 3;
    let p2 = 2_939_745u64 * u64::from(n2);
    let yc = (p2 >> 32) as u32; // year of century
    let ny = (p2 as u32) / 2_939_745 / 4; // day of (March-based) year
    let n3 = 2141 * ny + 197_913;
    let m = n3 >> 16; // 3..=14
    let d = (n3 & 0xFFFF) / 2141 + 1;
    let jan_feb = ny >= 306;
    let y = (100 * c + yc) as i32 - NS_L + i32::from(jan_feb);
    (y, if jan_feb { m - 12 } else { m }, d)
}

/// Civil date for days since 1970-01-01 (Hinnant's `civil_from_days`), any i32.
#[inline]
pub(crate) fn civil_from_days_hinnant(z: i32) -> (i32, u32, u32) {
    let z = i64::from(z) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y as i32, m, d)
}

impl Date {
    /// None if y/m/d is not a valid calendar date.
    pub fn from_ymd(y: i32, m: u32, d: u32) -> Option<Date> {
        if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
            return None;
        }
        Some(Date(days_from_civil(y, m, d)))
    }

    /// Date for a civil y/m/d the caller already knows is valid (no validation).
    #[inline]
    pub(crate) fn from_civil(y: i32, m: u32, d: u32) -> Date {
        Date(days_from_civil(y, m, d))
    }

    pub fn ymd(self) -> (i32, u32, u32) {
        civil_from_days(self.0)
    }

    /// Parse strictly "YYYY-MM-DD".
    pub fn parse(s: &str) -> Option<Date> {
        let b = s.as_bytes();
        if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
            return None;
        }
        let num = |r: std::ops::Range<usize>| -> Option<u32> {
            let mut v = 0u32;
            for &c in &b[r] {
                if !c.is_ascii_digit() {
                    return None;
                }
                v = v * 10 + u32::from(c - b'0');
            }
            Some(v)
        };
        Date::from_ymd(num(0..4)? as i32, num(5..7)?, num(8..10)?)
    }

    /// 0 = Monday .. 6 = Sunday.
    pub fn weekday(self) -> u32 {
        // 1970-01-01 was a Thursday (3).
        (i64::from(self.0) + 3).rem_euclid(7) as u32
    }

    /// Add calendar months; if target month is shorter, clamp to its last day.
    pub fn add_months(self, n: i32) -> Date {
        let (y, m, d) = self.ymd();
        let total = i64::from(y) * 12 + i64::from(m) - 1 + i64::from(n);
        let ny = total.div_euclid(12) as i32;
        let nm = total.rem_euclid(12) as u32 + 1;
        Date(days_from_civil(ny, nm, d.min(days_in_month(ny, nm))))
    }

    pub fn add_days(self, n: i32) -> Date {
        Date(self.0 + n)
    }

    /// Signed number of days from `self` to `other` (other - self).
    pub fn days_until(self, other: Date) -> i32 {
        other.0 - self.0
    }

    pub fn is_end_of_month(self) -> bool {
        let (y, m, d) = self.ymd();
        d == days_in_month(y, m)
    }
}

pub fn is_leap_year(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// Number of days in month `m` (1..=12) of year `y`. Panics-free: returns 0 for invalid months.
pub fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (y, m, d) = self.ymd();
        write!(f, "{y:04}-{m:02}-{d:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fast days->civil conversion equals Hinnant's on every day in its range (release
    /// builds; debug builds sample every 7th day) and at both edges of the range.
    #[test]
    fn neri_schneider_matches_hinnant_exhaustively() {
        let stride = if cfg!(debug_assertions) { 7 } else { 1 };
        let mut z = NS_MIN;
        while z <= NS_MAX {
            assert_eq!(civil_from_days(z), civil_from_days_hinnant(z), "day {z}");
            z = match z.checked_add(stride) {
                Some(v) => v,
                None => break,
            };
        }
        for z in [NS_MIN, NS_MIN + 1, NS_MAX - 1, NS_MAX, NS_MIN - 1, NS_MAX + 1, i32::MIN, i32::MAX, 0, -1] {
            assert_eq!(civil_from_days(z), civil_from_days_hinnant(z), "day {z}");
        }
        assert_eq!(Date(0).ymd(), (1970, 1, 1));
        assert_eq!(Date::from_ymd(2024, 2, 29).unwrap().ymd(), (2024, 2, 29));
    }
}

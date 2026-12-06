//! CONTRACT (frozen signatures; owner: agent "core-dates").
//! Conventions: 30/360 US (Bond Basis, incl. Feb end-of-month rules), 30E/360 (Eurobond),
//! ACT/360, ACT/365F, ACT/ACT ISDA, ACT/ACT ICMA. Start date inclusive, end exclusive.

use crate::date::{days_in_month, is_leap_year, Date};

#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash)]
pub enum DayCount {
    Thirty360US,
    Thirty360E,
    Act360,
    Act365F,
    ActActISDA,
    /// Needs reference period; use `year_fraction_icma`. `year_fraction` PANICS for this variant.
    ActActICMA,
}

impl DayCount {
    /// Parse names such as "30/360", "30E/360", "ACT/360", "ACT/365F", "ACT/ACT", "ACT/ACT ICMA" (case-insens).
    /// Compares ASCII-case-insensitively in place (no allocation per call).
    pub fn parse(s: &str) -> Option<DayCount> {
        use DayCount::*;
        const NAMES: [(&str, DayCount); 23] = [
            ("30/360", Thirty360US),
            ("30U/360", Thirty360US),
            ("30/360 US", Thirty360US),
            ("30/360 BOND BASIS", Thirty360US),
            ("BOND BASIS", Thirty360US),
            ("30E/360", Thirty360E),
            ("30/360E", Thirty360E),
            ("30/360 EUROBOND", Thirty360E),
            ("EUROBOND BASIS", Thirty360E),
            ("ACT/360", Act360),
            ("ACTUAL/360", Act360),
            ("ACT/365F", Act365F),
            ("ACT/365", Act365F),
            ("ACT/365 FIXED", Act365F),
            ("ACTUAL/365F", Act365F),
            ("ACTUAL/365", Act365F),
            ("ACT/ACT", ActActISDA),
            ("ACT/ACT ISDA", ActActISDA),
            ("ACTUAL/ACTUAL", ActActISDA),
            ("ACTUAL/ACTUAL ISDA", ActActISDA),
            ("ACT/ACT ICMA", ActActICMA),
            ("ACT/ACT ISMA", ActActICMA),
            ("ACTUAL/ACTUAL ICMA", ActActICMA),
        ];
        let t = s.trim();
        NAMES.iter().find(|(n, _)| t.eq_ignore_ascii_case(n)).map(|&(_, d)| d)
    }
}

fn is_last_day_of_feb(y: i32, m: u32, d: u32) -> bool {
    m == 2 && d == days_in_month(y, 2)
}

/// Day count between d1 (incl.) and d2 (excl.) under the convention's day-counting rule.
pub fn day_count(dc: DayCount, d1: Date, d2: Date) -> i32 {
    match dc {
        DayCount::Thirty360US => {
            let (y1, m1, mut dd1) = d1.ymd();
            let (y2, m2, mut dd2) = d2.ymd();
            let f1 = is_last_day_of_feb(y1, m1, dd1);
            let f2 = is_last_day_of_feb(y2, m2, dd2);
            if f1 && f2 {
                dd2 = 30;
            }
            if f1 {
                dd1 = 30;
            }
            if dd2 == 31 && dd1 >= 30 {
                dd2 = 30;
            }
            if dd1 == 31 {
                dd1 = 30;
            }
            360 * (y2 - y1) + 30 * (m2 as i32 - m1 as i32) + (dd2 as i32 - dd1 as i32)
        }
        DayCount::Thirty360E => {
            let (y1, m1, dd1) = d1.ymd();
            let (y2, m2, dd2) = d2.ymd();
            360 * (y2 - y1) + 30 * (m2 as i32 - m1 as i32) + (dd2.min(30) as i32 - dd1.min(30) as i32)
        }
        DayCount::Act360 | DayCount::Act365F | DayCount::ActActISDA | DayCount::ActActICMA => {
            d1.days_until(d2)
        }
    }
}

fn year_len(y: i32) -> f64 {
    if is_leap_year(y) {
        366.0
    } else {
        365.0
    }
}

/// Year fraction between d1 and d2. Not valid for ActActICMA.
pub fn year_fraction(dc: DayCount, d1: Date, d2: Date) -> f64 {
    match dc {
        DayCount::Thirty360US | DayCount::Thirty360E => f64::from(day_count(dc, d1, d2)) / 360.0,
        DayCount::Act360 => f64::from(day_count(dc, d1, d2)) / 360.0,
        DayCount::Act365F => f64::from(day_count(dc, d1, d2)) / 365.0,
        DayCount::ActActISDA => {
            if d1 > d2 {
                return -year_fraction(dc, d2, d1);
            }
            let (y1, _, _) = d1.ymd();
            let (y2, _, _) = d2.ymd();
            if y1 == y2 {
                return f64::from(d1.days_until(d2)) / year_len(y1);
            }
            let next_jan1 = Date::from_ymd(y1 + 1, 1, 1).expect("valid date");
            let jan1_y2 = Date::from_ymd(y2, 1, 1).expect("valid date");
            f64::from(d1.days_until(next_jan1)) / year_len(y1)
                + f64::from(y2 - y1 - 1)
                + f64::from(jan1_y2.days_until(d2)) / year_len(y2)
        }
        DayCount::ActActICMA => {
            panic!("year_fraction is not defined for ActActICMA; use year_fraction_icma")
        }
    }
}

/// ACT/ACT ICMA year fraction of [start, end] within reference coupon period [ref_start, ref_end]
/// having `freq` coupons per year: (end-start)/((ref_end-ref_start) * freq).
pub fn year_fraction_icma(start: Date, end: Date, ref_start: Date, ref_end: Date, freq: u32) -> f64 {
    f64::from(start.days_until(end)) / (f64::from(ref_start.days_until(ref_end)) * f64::from(freq))
}

//! CONTRACT (frozen signatures; owner: agent "core-dates").
//! Holidays are DATA supplied by the caller (no hardcoded holiday lists in the engine).

use crate::date::Date;

#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash)]
pub enum BusinessDayConv {
    Unadjusted,
    Following,
    ModifiedFollowing,
    Preceding,
}

impl BusinessDayConv {
    /// Parse "unadjusted"/"following"/"modified_following"/"mf"/"preceding" (case-insens).
    /// Normalizes on the stack (no allocation per call): ASCII-lowercased, ' ' and '-' read as '_'.
    pub fn parse(s: &str) -> Option<BusinessDayConv> {
        use BusinessDayConv::*;
        const NAMES: [(&[u8], BusinessDayConv); 9] = [
            (b"unadjusted", Unadjusted),
            (b"none", Unadjusted),
            (b"following", Following),
            (b"f", Following),
            (b"modified_following", ModifiedFollowing),
            (b"modifiedfollowing", ModifiedFollowing),
            (b"mf", ModifiedFollowing),
            (b"preceding", Preceding),
            (b"p", Preceding),
        ];
        let t = s.trim().as_bytes();
        let mut buf = [0u8; 18]; // longest name: "modified_following"
        if t.len() > buf.len() {
            return None;
        }
        for (o, &c) in buf.iter_mut().zip(t) {
            *o = match c {
                b' ' | b'-' => b'_',
                c => c.to_ascii_lowercase(),
            };
        }
        let u = &buf[..t.len()];
        NAMES.iter().find(|(n, _)| *n == u).map(|&(_, b)| b)
    }
}

/// Saturday/Sunday weekends plus an explicit sorted holiday list (binary search lookup).
#[derive(Clone, Debug, Default)]
pub struct Calendar {
    holidays: Vec<Date>,
}

impl Calendar {
    pub fn weekends_only() -> Self {
        Calendar { holidays: Vec::new() }
    }
    /// Sorts and dedups the input.
    pub fn with_holidays(mut holidays: Vec<Date>) -> Self {
        holidays.sort_unstable();
        holidays.dedup();
        Calendar { holidays }
    }

    /// True if `d` is neither a weekend (Sat/Sun) nor a listed holiday.
    pub fn is_business_day(&self, d: Date) -> bool {
        d.weekday() < 5 && self.holidays.binary_search(&d).is_err()
    }

    /// Roll `d` to a business day according to `conv`.
    pub fn adjust(&self, d: Date, conv: BusinessDayConv) -> Date {
        match conv {
            BusinessDayConv::Unadjusted => d,
            BusinessDayConv::Following => self.roll(d, 1),
            BusinessDayConv::Preceding => self.roll(d, -1),
            BusinessDayConv::ModifiedFollowing => {
                if self.is_business_day(d) {
                    return d; // no roll, so no month check needed
                }
                let f = self.roll(d, 1);
                if f.ymd().1 != d.ymd().1 {
                    self.roll(d, -1)
                } else {
                    f
                }
            }
        }
    }

    /// `adjust(d, ModifiedFollowing)` when the caller knows `next_month`, the first day of the
    /// month after `d`'s month: a forward roll that reaches it changed month.
    #[inline]
    pub(crate) fn modified_following_before(&self, d: Date, next_month: Date) -> Date {
        if self.is_business_day(d) {
            return d;
        }
        let f = self.roll(d, 1);
        if f >= next_month {
            self.roll(d, -1)
        } else {
            f
        }
    }

    fn roll(&self, mut d: Date, step: i32) -> Date {
        while !self.is_business_day(d) {
            d = d.add_days(step);
        }
        d
    }
}

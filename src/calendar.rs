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
    pub fn parse(s: &str) -> Option<BusinessDayConv> {
        let u = s.trim().to_ascii_lowercase().replace([' ', '-'], "_");
        match u.as_str() {
            "unadjusted" | "none" => Some(BusinessDayConv::Unadjusted),
            "following" | "f" => Some(BusinessDayConv::Following),
            "modified_following" | "modifiedfollowing" | "mf" => {
                Some(BusinessDayConv::ModifiedFollowing)
            }
            "preceding" | "p" => Some(BusinessDayConv::Preceding),
            _ => None,
        }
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
                let f = self.roll(d, 1);
                if f.ymd().1 != d.ymd().1 {
                    self.roll(d, -1)
                } else {
                    f
                }
            }
        }
    }

    fn roll(&self, mut d: Date, step: i32) -> Date {
        while !self.is_business_day(d) {
            d = d.add_days(step);
        }
        d
    }
}

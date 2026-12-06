//! Tests for date arithmetic, day-count conventions and business-day calendars.

use bond_engine::calendar::{BusinessDayConv, Calendar};
use bond_engine::date::{days_in_month, is_leap_year, Date};
use bond_engine::daycount::{day_count, year_fraction, year_fraction_icma, DayCount};

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::from_ymd(y, m, day).unwrap_or_else(|| panic!("invalid test date {y}-{m}-{day}"))
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-12, "{a} != {b}");
}

// ---------------------------------------------------------------- dates

#[test]
fn epoch_and_known_serials() {
    assert_eq!(d(1970, 1, 1), Date(0));
    assert_eq!(d(1970, 1, 2), Date(1));
    assert_eq!(d(1969, 12, 31), Date(-1));
    assert_eq!(d(2000, 1, 1), Date(10957));
    assert_eq!(d(2000, 3, 1), Date(11017));
    assert_eq!(d(2024, 2, 29), Date(19782));
}

#[test]
fn leap_year_rules() {
    assert!(is_leap_year(2000));
    assert!(!is_leap_year(1900));
    assert!(is_leap_year(2024));
    assert!(!is_leap_year(2023));
    assert!(!is_leap_year(2100));
    assert!(is_leap_year(1600));
    assert!(is_leap_year(0));
    assert!(is_leap_year(-4));
}

#[test]
fn days_in_month_table() {
    let normal = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    for (i, n) in normal.iter().enumerate() {
        assert_eq!(days_in_month(2023, i as u32 + 1), *n);
    }
    assert_eq!(days_in_month(2024, 2), 29);
    assert_eq!(days_in_month(1900, 2), 28);
    assert_eq!(days_in_month(2000, 2), 29);
}

#[test]
fn from_ymd_validation() {
    assert!(Date::from_ymd(2023, 2, 29).is_none());
    assert!(Date::from_ymd(1900, 2, 29).is_none());
    assert!(Date::from_ymd(2000, 2, 29).is_some());
    assert!(Date::from_ymd(2023, 0, 1).is_none());
    assert!(Date::from_ymd(2023, 13, 1).is_none());
    assert!(Date::from_ymd(2023, 1, 0).is_none());
    assert!(Date::from_ymd(2023, 4, 31).is_none());
    assert!(Date::from_ymd(2023, 12, 31).is_some());
}

#[test]
fn parse_strict() {
    assert_eq!(Date::parse("2024-02-29"), Some(d(2024, 2, 29)));
    assert_eq!(Date::parse("1970-01-01"), Some(Date(0)));
    for bad in [
        "", "2024-2-29", "2024/02/29", "2024-02-30", "2023-02-29", "2024-13-01", "2024-00-10",
        "20240229", "2024-02-29 ", " 2024-02-29", "2024-02-2x", "+024-02-29", "-024-02-29",
        "2024-02-290", "２０２４-02-29",
    ] {
        assert_eq!(Date::parse(bad), None, "{bad:?} should be rejected");
    }
}

#[test]
fn display_roundtrips_through_parse() {
    let x = d(2024, 7, 4);
    assert_eq!(x.to_string(), "2024-07-04");
    assert_eq!(Date::parse(&x.to_string()), Some(x));
    assert_eq!(d(5, 1, 2).to_string(), "0005-01-02");
}

#[test]
fn weekday_reference() {
    assert_eq!(Date(0).weekday(), 3); // 1970-01-01 Thursday
    assert_eq!(d(2000, 1, 1).weekday(), 5); // Saturday
    assert_eq!(d(2024, 1, 1).weekday(), 0); // Monday
    assert_eq!(d(2024, 2, 29).weekday(), 3); // Thursday
    assert_eq!(d(2023, 12, 31).weekday(), 6); // Sunday
    assert_eq!(d(1969, 12, 31).weekday(), 2); // Wednesday
    assert_eq!(d(1900, 1, 1).weekday(), 0); // Monday
}

#[test]
fn add_months_clamps_to_month_end() {
    assert_eq!(d(2023, 1, 31).add_months(1), d(2023, 2, 28));
    assert_eq!(d(2024, 1, 31).add_months(1), d(2024, 2, 29));
    assert_eq!(d(2023, 1, 31).add_months(2), d(2023, 3, 31));
    assert_eq!(d(2023, 3, 31).add_months(-1), d(2023, 2, 28));
    assert_eq!(d(2023, 8, 31).add_months(6), d(2024, 2, 29));
    assert_eq!(d(2024, 2, 29).add_months(12), d(2025, 2, 28));
    assert_eq!(d(2024, 2, 29).add_months(48), d(2028, 2, 29));
    assert_eq!(d(2023, 5, 15).add_months(0), d(2023, 5, 15));
    assert_eq!(d(2023, 11, 30).add_months(3), d(2024, 2, 29));
    assert_eq!(d(2023, 1, 15).add_months(-1), d(2022, 12, 15));
    assert_eq!(d(2023, 1, 15).add_months(-13), d(2021, 12, 15));
    assert_eq!(d(2023, 12, 15).add_months(1), d(2024, 1, 15));
    assert_eq!(d(2023, 6, 30).add_months(-120), d(2013, 6, 30));
}

#[test]
fn add_days_and_days_until() {
    assert_eq!(d(2024, 2, 28).add_days(1), d(2024, 2, 29));
    assert_eq!(d(2024, 2, 28).add_days(2), d(2024, 3, 1));
    assert_eq!(d(2023, 2, 28).add_days(1), d(2023, 3, 1));
    assert_eq!(d(2023, 12, 31).add_days(1), d(2024, 1, 1));
    assert_eq!(d(2024, 1, 1).days_until(d(2025, 1, 1)), 366);
    assert_eq!(d(2023, 1, 1).days_until(d(2024, 1, 1)), 365);
    assert_eq!(d(2024, 3, 1).days_until(d(2024, 1, 1)), -60);
}

#[test]
fn end_of_month() {
    assert!(d(2024, 2, 29).is_end_of_month());
    assert!(!d(2024, 2, 28).is_end_of_month());
    assert!(d(2023, 2, 28).is_end_of_month());
    assert!(d(2023, 4, 30).is_end_of_month());
    assert!(!d(2023, 4, 29).is_end_of_month());
    assert!(d(2023, 12, 31).is_end_of_month());
    assert!(!d(2023, 12, 30).is_end_of_month());
}

/// Exhaustive roundtrip: every day from year 1 to 2400 (and negative serials) must map to a
/// valid, strictly consecutive civil date and back.
#[test]
fn exhaustive_roundtrip_wide_range() {
    let start = d(1, 1, 1).0;
    let end = d(2400, 12, 31).0;
    let mut prev: Option<(i32, u32, u32)> = None;
    for serial in start..=end {
        let dt = Date(serial);
        let (y, m, day) = dt.ymd();
        assert_eq!(Date::from_ymd(y, m, day), Some(dt), "serial {serial}");
        assert_eq!(Date::parse(&dt.to_string()), Some(dt), "serial {serial}");
        assert!(day >= 1 && day <= days_in_month(y, m));
        if let Some((py, pm, pd)) = prev {
            let expected = if pd < days_in_month(py, pm) {
                (py, pm, pd + 1)
            } else if pm < 12 {
                (py, pm + 1, 1)
            } else {
                (py + 1, 1, 1)
            };
            assert_eq!((y, m, day), expected, "serial {serial}");
            assert_eq!(dt.weekday(), (Date(serial - 1).weekday() + 1) % 7);
        }
        prev = Some((y, m, day));
    }
}

#[test]
fn roundtrip_ymd_to_date_and_back() {
    for y in (-400..=3000).step_by(1) {
        for m in 1..=12 {
            for day in [1, 15, days_in_month(y, m)] {
                let dt = Date::from_ymd(y, m, day).unwrap();
                assert_eq!(dt.ymd(), (y, m, day));
            }
        }
    }
}

#[test]
fn year_length_matches_leap_rule() {
    for y in 1800..2200 {
        let len = d(y, 1, 1).days_until(d(y + 1, 1, 1));
        assert_eq!(len, if is_leap_year(y) { 366 } else { 365 }, "year {y}");
    }
}

// ------------------------------------------------------------ day counts

#[test]
fn daycount_parse_spellings() {
    use DayCount::*;
    let cases = [
        ("30/360", Thirty360US),
        ("30U/360", Thirty360US),
        ("30u/360", Thirty360US),
        ("30E/360", Thirty360E),
        ("30e/360", Thirty360E),
        ("ACT/360", Act360),
        ("act/360", Act360),
        ("ACT/365F", Act365F),
        ("act/365f", Act365F),
        ("ACT/365", Act365F),
        ("ACT/ACT", ActActISDA),
        ("ACT/ACT ISDA", ActActISDA),
        ("act/act isda", ActActISDA),
        ("ACT/ACT ICMA", ActActICMA),
        ("Act/Act Icma", ActActICMA),
        ("  ACT/360 ", Act360),
    ];
    for (s, want) in cases {
        assert_eq!(DayCount::parse(s), Some(want), "{s}");
    }
    for bad in ["", "foo", "30/365", "ACT/", "ACT/ACT XYZ"] {
        assert_eq!(DayCount::parse(bad), None, "{bad}");
    }
}

#[test]
fn thirty360_us_basic() {
    let dc = DayCount::Thirty360US;
    assert_eq!(day_count(dc, d(2023, 1, 15), d(2023, 7, 15)), 180);
    assert_eq!(day_count(dc, d(2023, 1, 1), d(2024, 1, 1)), 360);
    assert_eq!(day_count(dc, d(2023, 3, 15), d(2023, 3, 16)), 1);
    // d1 = 31 -> 30; d2 = 31 and d1 >= 30 -> 30
    assert_eq!(day_count(dc, d(2023, 1, 31), d(2023, 3, 31)), 60);
    // d1 = 30 and d2 = 31 -> d2 = 30
    assert_eq!(day_count(dc, d(2023, 1, 30), d(2023, 3, 31)), 60);
    // d1 < 30 and d2 = 31 stays 31
    assert_eq!(day_count(dc, d(2023, 1, 29), d(2023, 3, 31)), 62);
    assert_eq!(day_count(dc, d(2023, 1, 15), d(2023, 1, 31)), 16);
    // d1 = 31, d2 < 31
    assert_eq!(day_count(dc, d(2023, 1, 31), d(2023, 3, 15)), 45);
    // negative direction
    assert_eq!(day_count(dc, d(2023, 7, 15), d(2023, 1, 15)), -180);
    close(year_fraction(dc, d(2023, 1, 15), d(2023, 7, 15)), 0.5);
}

#[test]
fn thirty360_us_february_rules() {
    let dc = DayCount::Thirty360US;
    // last-Feb to last-Feb: both -> 30 => full years
    assert_eq!(day_count(dc, d(2023, 2, 28), d(2024, 2, 29)), 360);
    assert_eq!(day_count(dc, d(2023, 2, 28), d(2025, 2, 28)), 720);
    assert_eq!(day_count(dc, d(2024, 2, 29), d(2025, 2, 28)), 360);
    // last-Feb start becomes 30; end 31 becomes 30
    assert_eq!(day_count(dc, d(2023, 2, 28), d(2023, 3, 31)), 30);
    assert_eq!(day_count(dc, d(2024, 2, 29), d(2024, 3, 31)), 30);
    assert_eq!(day_count(dc, d(2023, 2, 28), d(2023, 8, 31)), 180);
    // Feb 28 in a leap year is NOT end of Feb
    assert_eq!(day_count(dc, d(2024, 2, 28), d(2024, 3, 31)), 33);
    // end in Feb only: d2 stays 28/29 when d1 is not last-Feb
    assert_eq!(day_count(dc, d(2023, 1, 30), d(2023, 2, 28)), 28);
    assert_eq!(day_count(dc, d(2024, 1, 30), d(2024, 2, 29)), 29);
    assert_eq!(day_count(dc, d(2023, 1, 31), d(2023, 2, 28)), 28);
    // last-Feb start to ordinary day
    assert_eq!(day_count(dc, d(2023, 2, 28), d(2023, 3, 15)), 15);
    assert_eq!(day_count(dc, d(2023, 2, 28), d(2023, 3, 1)), 1);
}

#[test]
fn thirty360_e() {
    let dc = DayCount::Thirty360E;
    assert_eq!(day_count(dc, d(2023, 1, 31), d(2023, 3, 31)), 60);
    assert_eq!(day_count(dc, d(2023, 1, 29), d(2023, 3, 31)), 61); // 31 -> 30 regardless
    assert_eq!(day_count(dc, d(2023, 1, 30), d(2023, 3, 31)), 60);
    // no February special-casing in 30E/360
    assert_eq!(day_count(dc, d(2023, 2, 28), d(2023, 3, 31)), 32);
    assert_eq!(day_count(dc, d(2023, 2, 28), d(2024, 2, 29)), 361);
    assert_eq!(day_count(dc, d(2023, 1, 1), d(2024, 1, 1)), 360);
    close(year_fraction(dc, d(2023, 1, 1), d(2023, 7, 1)), 0.5);
}

#[test]
fn act_360_and_365f() {
    let a = d(2024, 1, 1);
    let b = d(2025, 1, 1); // 366 days
    assert_eq!(day_count(DayCount::Act360, a, b), 366);
    close(year_fraction(DayCount::Act360, a, b), 366.0 / 360.0);
    close(year_fraction(DayCount::Act365F, a, b), 366.0 / 365.0);
    close(year_fraction(DayCount::Act365F, d(2023, 1, 1), d(2024, 1, 1)), 1.0);
    close(year_fraction(DayCount::Act360, d(2023, 1, 1), d(2023, 7, 1)), 181.0 / 360.0);
    close(year_fraction(DayCount::Act365F, d(2023, 7, 1), d(2023, 1, 1)), -181.0 / 365.0);
    close(year_fraction(DayCount::Act360, a, a), 0.0);
}

#[test]
fn act_act_isda_same_year() {
    let dc = DayCount::ActActISDA;
    close(year_fraction(dc, d(2023, 1, 1), d(2023, 7, 1)), 181.0 / 365.0);
    close(year_fraction(dc, d(2024, 1, 1), d(2024, 7, 1)), 182.0 / 366.0);
    close(year_fraction(dc, d(2024, 3, 5), d(2024, 3, 5)), 0.0);
    assert_eq!(day_count(dc, d(2024, 1, 1), d(2024, 7, 1)), 182);
}

#[test]
fn act_act_isda_year_crossing() {
    let dc = DayCount::ActActISDA;
    // ISDA definitions example: 2003-11-01 -> 2004-05-01 = 61/365 + 121/366
    close(
        year_fraction(dc, d(2003, 11, 1), d(2004, 5, 1)),
        61.0 / 365.0 + 121.0 / 366.0,
    );
    assert!((year_fraction(dc, d(2003, 11, 1), d(2004, 5, 1)) - 0.497724).abs() < 1e-6);
    // 2023-07-01 -> 2024-07-01
    close(
        year_fraction(dc, d(2023, 7, 1), d(2024, 7, 1)),
        184.0 / 365.0 + 182.0 / 366.0,
    );
    // whole calendar years
    close(year_fraction(dc, d(2023, 1, 1), d(2024, 1, 1)), 1.0);
    close(year_fraction(dc, d(2024, 1, 1), d(2025, 1, 1)), 1.0);
    close(year_fraction(dc, d(2020, 1, 1), d(2025, 1, 1)), 5.0);
    // spanning multiple whole years
    close(
        year_fraction(dc, d(2022, 7, 1), d(2025, 7, 1)),
        184.0 / 365.0 + 2.0 + 181.0 / 365.0,
    );
    // end exactly on Jan 1
    close(year_fraction(dc, d(2023, 7, 1), d(2024, 1, 1)), 184.0 / 365.0);
    // reversed gives negative
    close(
        year_fraction(dc, d(2004, 5, 1), d(2003, 11, 1)),
        -(61.0 / 365.0 + 121.0 / 366.0),
    );
    // additive across a split point
    let (a, m, b) = (d(2022, 3, 10), d(2023, 1, 1), d(2024, 9, 20));
    close(
        year_fraction(dc, a, b),
        year_fraction(dc, a, m) + year_fraction(dc, m, b),
    );
}

#[test]
fn act_act_icma() {
    // Semi-annual period 2023-01-15 -> 2023-07-15 (181 days); accrual 2023-01-15 -> 2023-04-15 (90 days)
    close(
        year_fraction_icma(d(2023, 1, 15), d(2023, 4, 15), d(2023, 1, 15), d(2023, 7, 15), 2),
        90.0 / (181.0 * 2.0),
    );
    // full period is exactly 1/freq
    close(
        year_fraction_icma(d(2023, 1, 15), d(2023, 7, 15), d(2023, 1, 15), d(2023, 7, 15), 2),
        0.5,
    );
    close(
        year_fraction_icma(d(2024, 2, 29), d(2024, 5, 29), d(2024, 2, 29), d(2024, 5, 29), 4),
        0.25,
    );
    close(
        year_fraction_icma(d(2023, 1, 15), d(2023, 1, 15), d(2023, 1, 15), d(2023, 7, 15), 2),
        0.0,
    );
    assert_eq!(day_count(DayCount::ActActICMA, d(2023, 1, 1), d(2023, 1, 31)), 30);
}

#[test]
#[should_panic]
fn year_fraction_icma_variant_panics() {
    let _ = year_fraction(DayCount::ActActICMA, d(2023, 1, 1), d(2023, 7, 1));
}

#[test]
fn thirty360_full_year_property() {
    // For every start day in a leap and non-leap year, +12 months == exactly 360 (US, for non-edge days).
    for serial in d(2023, 1, 1).0..d(2025, 1, 1).0 {
        let s = Date(serial);
        let e = s.add_months(12);
        let (_, _, day) = s.ymd();
        if day <= 27 {
            assert_eq!(day_count(DayCount::Thirty360US, s, e), 360, "{s}");
            assert_eq!(day_count(DayCount::Thirty360E, s, e), 360, "{s}");
        }
    }
}

// -------------------------------------------------------------- calendar

#[test]
fn bdc_parse() {
    use BusinessDayConv::*;
    for (s, want) in [
        ("unadjusted", Unadjusted),
        ("Unadjusted", Unadjusted),
        ("following", Following),
        ("FOLLOWING", Following),
        ("modified_following", ModifiedFollowing),
        ("Modified_Following", ModifiedFollowing),
        ("mf", ModifiedFollowing),
        ("MF", ModifiedFollowing),
        ("preceding", Preceding),
        ("Preceding", Preceding),
    ] {
        assert_eq!(BusinessDayConv::parse(s), Some(want), "{s}");
    }
    assert_eq!(BusinessDayConv::parse("nope"), None);
    assert_eq!(BusinessDayConv::parse(""), None);
}

#[test]
fn weekends_are_not_business_days() {
    let cal = Calendar::weekends_only();
    assert!(cal.is_business_day(d(2024, 1, 5))); // Friday
    assert!(!cal.is_business_day(d(2024, 1, 6))); // Saturday
    assert!(!cal.is_business_day(d(2024, 1, 7))); // Sunday
    assert!(cal.is_business_day(d(2024, 1, 8))); // Monday
}

#[test]
fn holidays_sorted_deduped_and_looked_up() {
    let cal = Calendar::with_holidays(vec![
        d(2024, 12, 25),
        d(2024, 1, 1),
        d(2024, 12, 25),
        d(2024, 7, 4),
    ]);
    assert!(!cal.is_business_day(d(2024, 1, 1)));
    assert!(!cal.is_business_day(d(2024, 7, 4)));
    assert!(!cal.is_business_day(d(2024, 12, 25)));
    assert!(cal.is_business_day(d(2024, 1, 2)));
    assert!(cal.is_business_day(d(2024, 12, 24)));
    assert!(cal.is_business_day(d(2025, 1, 1)));
    // an empty-holiday calendar built through with_holidays matches weekends_only
    let empty = Calendar::with_holidays(vec![]);
    assert!(empty.is_business_day(d(2024, 1, 1)));
}

#[test]
fn holiday_on_weekend_is_harmless() {
    // Saturday holiday does not make Friday or Monday non-business days.
    let cal = Calendar::with_holidays(vec![d(2024, 1, 6)]);
    assert!(!cal.is_business_day(d(2024, 1, 6)));
    assert_eq!(cal.adjust(d(2024, 1, 6), BusinessDayConv::Following), d(2024, 1, 8));
    assert_eq!(cal.adjust(d(2024, 1, 6), BusinessDayConv::Preceding), d(2024, 1, 5));
}

#[test]
fn adjust_business_day_unchanged() {
    let cal = Calendar::weekends_only();
    let wed = d(2024, 1, 3);
    for c in [
        BusinessDayConv::Unadjusted,
        BusinessDayConv::Following,
        BusinessDayConv::ModifiedFollowing,
        BusinessDayConv::Preceding,
    ] {
        assert_eq!(cal.adjust(wed, c), wed);
    }
}

#[test]
fn adjust_weekend() {
    let cal = Calendar::weekends_only();
    let sat = d(2024, 1, 6);
    let sun = d(2024, 1, 7);
    assert_eq!(cal.adjust(sat, BusinessDayConv::Unadjusted), sat);
    assert_eq!(cal.adjust(sat, BusinessDayConv::Following), d(2024, 1, 8));
    assert_eq!(cal.adjust(sun, BusinessDayConv::Following), d(2024, 1, 8));
    assert_eq!(cal.adjust(sat, BusinessDayConv::Preceding), d(2024, 1, 5));
    assert_eq!(cal.adjust(sun, BusinessDayConv::Preceding), d(2024, 1, 5));
    assert_eq!(cal.adjust(sat, BusinessDayConv::ModifiedFollowing), d(2024, 1, 8));
}

#[test]
fn adjust_with_consecutive_holidays() {
    // Fri 2024-01-05 and Mon 2024-01-08 closed -> Following from Sat lands on Tue.
    let cal = Calendar::with_holidays(vec![d(2024, 1, 5), d(2024, 1, 8)]);
    assert_eq!(cal.adjust(d(2024, 1, 6), BusinessDayConv::Following), d(2024, 1, 9));
    assert_eq!(cal.adjust(d(2024, 1, 6), BusinessDayConv::Preceding), d(2024, 1, 4));
    assert_eq!(cal.adjust(d(2024, 1, 5), BusinessDayConv::Following), d(2024, 1, 9));
}

#[test]
fn modified_following_month_end() {
    let cal = Calendar::weekends_only();
    // 2023-09-30 is Saturday: Following would be Oct 2 (next month) -> go back to Fri Sep 29.
    assert_eq!(d(2023, 9, 30).weekday(), 5);
    assert_eq!(cal.adjust(d(2023, 9, 30), BusinessDayConv::Following), d(2023, 10, 2));
    assert_eq!(cal.adjust(d(2023, 9, 30), BusinessDayConv::ModifiedFollowing), d(2023, 9, 29));
    // 2024-03-31 is Sunday
    assert_eq!(d(2024, 3, 31).weekday(), 6);
    assert_eq!(cal.adjust(d(2024, 3, 31), BusinessDayConv::ModifiedFollowing), d(2024, 3, 29));
    // Month end with holiday on the preceding Friday as well: Sat 2023-09-30, Fri 29 closed.
    let cal2 = Calendar::with_holidays(vec![d(2023, 9, 29)]);
    assert_eq!(cal2.adjust(d(2023, 9, 30), BusinessDayConv::ModifiedFollowing), d(2023, 9, 28));
    // Mid-month weekend behaves like Following
    assert_eq!(cal.adjust(d(2023, 9, 16), BusinessDayConv::ModifiedFollowing), d(2023, 9, 18));
    // Holiday on a Friday month end rolls back
    let cal3 = Calendar::with_holidays(vec![d(2024, 5, 31)]);
    assert_eq!(cal3.adjust(d(2024, 5, 31), BusinessDayConv::ModifiedFollowing), d(2024, 5, 30));
    // year end: Sunday 2023-12-31 -> Following is Jan 1 2024 -> back to Fri Dec 29
    assert_eq!(cal.adjust(d(2023, 12, 31), BusinessDayConv::ModifiedFollowing), d(2023, 12, 29));
}

#[test]
fn preceding_crosses_month_boundary() {
    let cal = Calendar::weekends_only();
    // 2023-10-01 is a Sunday; Preceding goes to Fri Sep 29.
    assert_eq!(cal.adjust(d(2023, 10, 1), BusinessDayConv::Preceding), d(2023, 9, 29));
}

#[test]
fn adjust_result_is_always_business_day() {
    let cal = Calendar::with_holidays(vec![d(2024, 1, 1), d(2024, 1, 2), d(2024, 12, 25)]);
    for serial in d(2023, 12, 20).0..d(2025, 1, 10).0 {
        for c in [
            BusinessDayConv::Following,
            BusinessDayConv::ModifiedFollowing,
            BusinessDayConv::Preceding,
        ] {
            let adj = cal.adjust(Date(serial), c);
            assert!(cal.is_business_day(adj), "{} {:?}", Date(serial), c);
        }
    }
}

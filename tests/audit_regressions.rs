//! Regression tests from the independent pricing audit. Each test pins a convention with a
//! hand-derived expected value (explicit day counts in comments) that the pre-audit engine
//! got wrong, plus continuity checks that are convention-independent.

use bond_engine::calendar::{BusinessDayConv, Calendar};
use bond_engine::date::Date;
use bond_engine::daycount::DayCount;
use bond_engine::pricing::*;
use bond_engine::schedule::{build_schedule, Bond, Frequency, Schedule};

fn d(y: i32, m: u32, dd: u32) -> Date {
    Date::from_ymd(y, m, dd).unwrap()
}

fn bond(coupon: f64, freq: Frequency, dc: DayCount, issue: Date, mat: Date) -> Bond {
    Bond {
        id: "AUDIT".into(),
        face: 100.0,
        coupon_rate: coupon,
        issue_date: issue,
        maturity: mat,
        freq,
        day_count: dc,
        bdc: BusinessDayConv::Unadjusted,
        first_coupon: None,
        amortization: vec![],
    }
}

fn sched(b: &Bond) -> Schedule {
    build_schedule(b, &Calendar::weekends_only()).unwrap()
}

fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} vs {b} (diff {:e}, tol {tol})", (a - b).abs());
}

/// PV of the flows from index `from` with exponents e0, e0+tau, e0+tau+1, ...
fn pv(s: &Schedule, from: usize, f: f64, y: f64, e0: f64, tau: f64) -> f64 {
    let mut tot = 0.0;
    for (k, c) in s.flows[from..].iter().enumerate() {
        let e = if k == 0 { e0 } else { e0 + tau + (k - 1) as f64 };
        tot += (c.coupon + c.principal) * (1.0 + y / f).powf(-e);
    }
    tot
}

// ------------------------------------------------------------------------------------------
// (a) payment pending on a non-business day
// ------------------------------------------------------------------------------------------

#[test]
fn pending_payment_is_due_now_and_later_flows_use_fractional_period() {
    // 2022-01-15 is a Saturday; Following pays Monday 2022-01-17. Settle Sunday 2022-01-16.
    let mut b = bond(0.05, Frequency::SemiAnnual, DayCount::ActActICMA, d(2020, 1, 15), d(2025, 1, 15));
    b.bdc = BusinessDayConv::Following;
    let s = sched(&b);
    let i = s.flows.iter().position(|c| c.period_end == d(2022, 1, 15)).unwrap();
    assert_eq!(s.flows[i].pay_date, d(2022, 1, 17));
    let settle = d(2022, 1, 16);
    let y = 0.06;
    // pending coupon 2.5 at exponent 0; next period [Jan 15, Jul 15 2022] = 181 days, settle is
    // 1 day in => w = 180/181 for the Jul flow, +1 per later flow.
    let want = 2.5 + pv(&s, i + 1, 2.0, y, 180.0 / 181.0, 1.0);
    near(dirty_price_from_yield(&b, &s, settle, y), want, 1e-12);
    // accrued = pending coupon + 1 day of the new period (ICMA: 0.05/2 * 1/181 * 100)
    near(accrued_interest(&b, &s, settle), 2.5 + 2.5 / 181.0, 1e-12);
}

#[test]
fn clean_price_is_continuous_through_payment_lag_windows() {
    // Long holiday block over a coupon date: Following (pending window) and Preceding (paid
    // early window). The clean price (yield fixed) must move smoothly day by day.
    let hol: Vec<Date> = (0..10).map(|k| d(2026, 1, 10).add_days(k)).collect();
    let cal = Calendar::with_holidays(hol);
    for bdc in [BusinessDayConv::Following, BusinessDayConv::Preceding, BusinessDayConv::ModifiedFollowing] {
        for dc in [DayCount::ActActICMA, DayCount::Thirty360US, DayCount::Act365F] {
            let mut b = bond(0.08, Frequency::Quarterly, dc, d(2020, 1, 15), d(2030, 1, 15));
            b.bdc = bdc;
            let s = build_schedule(&b, &cal).unwrap();
            let y = 0.07;
            let mut prev: Option<f64> = None;
            for k in 0..30 {
                let settle = d(2025, 12, 31).add_days(k);
                let c = clean_price_from_yield(&b, &s, settle, y);
                let a = accrued_interest(&b, &s, settle);
                near(c + a, dirty_price_from_yield(&b, &s, settle, y), 1e-12);
                if let Some(p) = prev {
                    // daily pull-to-par drift is ~1e-3; a coupon-sized jump would be ~2
                    assert!((c - p).abs() < 0.01, "{bdc:?} {dc:?}: clean jumps {p} -> {c} at {settle}");
                }
                prev = Some(c);
            }
        }
    }
}

#[test]
fn coupon_paid_early_gives_negative_accrued() {
    // 2022-01-15 (Sat) rolled Preceding to Fri 2022-01-14. Settle Jan 14: the seller received
    // the coupon covering Jan 14->15, so accrued = -(1 day) = -2.5 * 1/184 (period Jul15-Jan15).
    let mut b = bond(0.05, Frequency::SemiAnnual, DayCount::ActActICMA, d(2020, 1, 15), d(2025, 1, 15));
    b.bdc = BusinessDayConv::Preceding;
    let s = sched(&b);
    let settle = d(2022, 1, 14);
    near(accrued_interest(&b, &s, settle), -2.5 / 184.0, 1e-12);
    // Remaining flows: first at Jul 15 2022, exponent = 1/184 (rest of old period) + 1.
    let i = s.flows.iter().position(|c| c.period_end == d(2022, 7, 15)).unwrap();
    let y = 0.04;
    near(dirty_price_from_yield(&b, &s, settle, y), pv(&s, i, 2.0, y, 1.0 / 184.0 + 1.0, 1.0), 1e-12);
}

// ------------------------------------------------------------------------------------------
// (b) off-grid first coupon -> irregular second period
// ------------------------------------------------------------------------------------------

#[test]
fn off_grid_first_coupon_second_period_is_fractional() {
    // Grid Jan 15 / Jul 15 (maturity 2025-01-15); first coupon 2020-05-15 is off grid, so the
    // second period [May 15, Jul 15 2020] (61 days) is irregular inside quasi [Jan 15, Jul 15]
    // (182 days). First period quasi walks back from May 15: [Nov 15 2019, May 15 2020] = 182.
    let mut b = bond(0.06, Frequency::SemiAnnual, DayCount::ActActICMA, d(2020, 1, 10), d(2025, 1, 15));
    b.first_coupon = Some(d(2020, 5, 15));
    let s = sched(&b);
    assert_eq!(s.flows[0].period_end, d(2020, 5, 15));
    assert_eq!(s.flows[1].period_end, d(2020, 7, 15));
    let settle = d(2020, 3, 1);
    let y = 0.05;
    let w = 75.0 / 182.0; // Mar 1 -> May 15
    let tau = 61.0 / 182.0;
    near(dirty_price_from_yield(&b, &s, settle, y), pv(&s, 0, 2.0, y, w, tau), 1e-12);
    // durations now bounded by time to maturity (pre-audit: inflated by 1 - tau period)
    let r = risk(&b, &s, settle, y);
    let periods_to_mat = w + tau + (s.flows.len() - 2) as f64;
    assert!(r.macaulay < periods_to_mat / 2.0);
    // yield round trip still exact
    let px = clean_price_from_yield(&b, &s, settle, y);
    near(yield_from_clean_price(&b, &s, settle, px).unwrap(), y, 1e-10);
}

// ------------------------------------------------------------------------------------------
// (c) end-of-month rule only when conventional
// ------------------------------------------------------------------------------------------

#[test]
fn fixed_day_28th_bond_has_no_spurious_month_end_stub() {
    // Issued 2024-02-28 (NOT month end in a leap year), maturing 2034-02-28 (month end).
    let b = bond(0.07, Frequency::SemiAnnual, DayCount::Thirty360US, d(2024, 2, 28), d(2034, 2, 28));
    let s = sched(&b);
    assert_eq!(s.flows.len(), 20, "no 1-day stub");
    assert_eq!(s.flows[0].period_end, d(2024, 8, 28));
    for c in &s.flows {
        near(c.coupon, 3.5, 1e-12);
        let (_, m, dd) = c.period_end.ymd();
        assert!(dd == 28, "period end {} not on the 28th (month {m})", c.period_end);
    }
    // Oct 30 / Apr 30 bond
    let b = bond(0.05, Frequency::SemiAnnual, DayCount::ActActICMA, d(2023, 10, 30), d(2028, 4, 30));
    let s = sched(&b);
    assert_eq!(s.flows.len(), 9);
    assert_eq!(s.flows[0].period_end, d(2024, 4, 30));
    assert_eq!(s.flows[1].period_end, d(2024, 10, 30));
}

#[test]
fn month_end_rule_kept_for_month_end_anchor_and_genuine_stub() {
    // month-end anchor: Aug 31 -> Feb 28/29
    let b = bond(0.05, Frequency::SemiAnnual, DayCount::ActActICMA, d(2024, 8, 31), d(2027, 2, 28));
    let s = sched(&b);
    let ends: Vec<Date> = s.flows.iter().map(|c| c.period_end).collect();
    assert_eq!(ends, vec![d(2025, 2, 28), d(2025, 8, 31), d(2026, 2, 28), d(2026, 8, 31), d(2027, 2, 28)]);
    // mid-month issue with a front stub, June-30 maturity: Dec 31 / Jun 30 coupons
    let b = bond(0.05, Frequency::SemiAnnual, DayCount::ActActICMA, d(2020, 3, 10), d(2030, 6, 30));
    let s = sched(&b);
    assert_eq!(s.flows[0].period_end, d(2020, 6, 30));
    assert_eq!(s.flows[1].period_end, d(2020, 12, 31));
}

// ------------------------------------------------------------------------------------------
// (d) ACT/ACT ICMA accrual and discounting in a long first stub
// ------------------------------------------------------------------------------------------

#[test]
fn icma_long_stub_accrued_sums_quasi_periods() {
    // Grid Mar 1 / Sep 1. Long first period [2019-12-01, 2020-09-01] spans quasi periods
    // [2019-09-01, 2020-03-01] (182 days) and [2020-03-01, 2020-09-01] (184 days).
    let mut b = bond(0.06, Frequency::SemiAnnual, DayCount::ActActICMA, d(2019, 12, 1), d(2025, 3, 1));
    b.first_coupon = Some(d(2020, 9, 1));
    let s = sched(&b);
    // coupon = 6 * (91/182 + 184/184) / 2 = 4.5
    near(s.flows[0].coupon, 4.5, 1e-12);
    let settle = d(2020, 6, 1);
    // accrued = 6/2 * (91/182 + 92/184) = 3.0 (pre-audit: 6/2 * 183/182 = 3.0165)
    near(accrued_interest(&b, &s, settle), 3.0, 1e-12);
    // accrued at the last day equals the full coupon (continuity into payment)
    near(accrued_interest(&b, &s, d(2020, 8, 31)), 3.0 * (91.0 / 182.0 + 183.0 / 184.0), 1e-12);
    // discounting: Jun 1 -> Sep 1 = 92 days of the 184-day quasi period => w = 0.5 exactly
    let y = 0.05;
    near(dirty_price_from_yield(&b, &s, settle, y), pv(&s, 0, 2.0, y, 0.5, 1.0), 1e-12);
    // settle in the earlier quasi period: Jan 1 -> Mar 1 = 60/182, plus one full quasi period
    let settle = d(2020, 1, 1);
    near(dirty_price_from_yield(&b, &s, settle, y), pv(&s, 0, 2.0, y, 60.0 / 182.0 + 1.0, 1.0), 1e-12);
    near(accrued_interest(&b, &s, settle), 3.0 * 31.0 / 182.0, 1e-12);
}

// ------------------------------------------------------------------------------------------
// 30/360: E = 360/f, DSC = E - A (Excel PRICE / SIFMA)
// ------------------------------------------------------------------------------------------

#[test]
fn thirty_360_uses_nominal_period_and_dsc_equals_e_minus_a() {
    // Month-end bond, period [2023-08-31, 2024-02-29]. Settle 2024-01-15.
    // A = d30US(Aug 31, Jan 15) = 360 - 210 + (15 - 30) = 135, E = 180 => w = 45/180 = 0.25.
    // (pre-audit: d30(Jan 15, Feb 29) / d30(Aug 31, Feb 29) = 44/179)
    let b = bond(0.08, Frequency::SemiAnnual, DayCount::Thirty360US, d(2023, 8, 31), d(2028, 2, 29));
    let s = sched(&b);
    assert_eq!(s.flows[0].period_end, d(2024, 2, 29));
    let y = 0.07;
    near(dirty_price_from_yield(&b, &s, d(2024, 1, 15), y), pv(&s, 0, 2.0, y, 0.25, 1.0), 1e-12);
    // accrued fraction + remaining fraction = 1: accrued = 8 * 135/360 = 3.0
    near(accrued_interest(&b, &s, d(2024, 1, 15)), 3.0, 1e-12);
}

#[test]
fn excel_price_reference_example() {
    // Microsoft's PRICE documentation example: settle 2008-02-15, maturity 2017-11-15,
    // 5.75% semiannual, yield 6.5%, basis 0 (30/360 US) => 94.63436162.
    let b = bond(0.0575, Frequency::SemiAnnual, DayCount::Thirty360US, d(2007, 11, 15), d(2017, 11, 15));
    let s = sched(&b);
    near(clean_price_from_yield(&b, &s, d(2008, 2, 15), 0.065), 94.63436162, 1e-7);
}

// ------------------------------------------------------------------------------------------
// numerical guards
// ------------------------------------------------------------------------------------------

#[test]
fn yield_at_or_below_minus_frequency_is_nan_not_garbage() {
    // 1 + y/f <= 0: v = 1/a is negative, powf(neg, w) is NaN and integer steps alternate sign.
    // Pre-audit, on a coupon date (w = 1) this returned a FINITE alternating-sign sum.
    let b = bond(0.05, Frequency::SemiAnnual, DayCount::Thirty360US, d(2020, 1, 15), d(2030, 1, 15));
    let s = sched(&b);
    for y in [-2.0, -2.5, -10.0] {
        assert!(dirty_price_from_yield(&b, &s, d(2022, 1, 15), y).is_nan(), "y={y}");
    }
    let r = risk(&b, &s, d(2022, 1, 15), -2.5);
    assert_eq!(r.dv01, 0.0);
    // still fine just above the singularity
    assert!(dirty_price_from_yield(&b, &s, d(2022, 1, 15), -1.9).is_finite());
}

#[test]
fn amortizing_accrual_on_outstanding_and_price_per_original_face() {
    // 4% annual ACT/ACT ICMA, 50% repaid on 2022-06-01. Settle 2022-12-01 (half-way through the
    // 2022-06-01..2023-06-01 period, 183/365 days): accrued = 4 * 0.5 * 183/365 per 100 original.
    let mut b = bond(0.04, Frequency::Annual, DayCount::ActActICMA, d(2020, 6, 1), d(2024, 6, 1));
    b.face = 1000.0;
    b.amortization = vec![(d(2022, 6, 1), 0.5)];
    let s = sched(&b);
    let settle = d(2022, 12, 1);
    near(accrued_interest(&b, &s, settle), 4.0 * 0.5 * 183.0 / 365.0, 1e-12);
    // remaining flows: 2023: 2 coupon (on 50) ; 2024: 2 + 50, w = 182/365
    let y = 0.03;
    let w = 182.0 / 365.0;
    let want = 2.0 / 1.03f64.powf(w) + 52.0 / 1.03f64.powf(w + 1.0);
    near(dirty_price_from_yield(&b, &s, settle, y), want, 1e-12);
}

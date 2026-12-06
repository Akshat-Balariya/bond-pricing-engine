use bond_engine::calendar::{BusinessDayConv, Calendar};
use bond_engine::date::Date;
use bond_engine::daycount::DayCount;
use bond_engine::error::Error;
use bond_engine::pricing::*;
use bond_engine::schedule::{build_schedule, Bond, Frequency, Schedule};

fn d(y: i32, m: u32, dd: u32) -> Date {
    Date::from_ymd(y, m, dd).unwrap()
}

fn mk(coupon: f64, freq: Frequency, dc: DayCount, issue: Date, mat: Date) -> (Bond, Schedule) {
    let b = Bond {
        id: "T".into(),
        face: 100.0,
        coupon_rate: coupon,
        issue_date: issue,
        maturity: mat,
        freq,
        day_count: dc,
        bdc: BusinessDayConv::Unadjusted,
        first_coupon: None,
        amortization: vec![],
    };
    let s = build_schedule(&b, &Calendar::weekends_only()).unwrap();
    (b, s)
}

fn close(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} vs {b} (tol {tol})");
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 11) as f64) / ((1u64 << 53) as f64)
    }
}

#[test]
fn par_bond_on_coupon_date() {
    for &(f, n) in &[(Frequency::SemiAnnual, 2.0), (Frequency::Annual, 1.0), (Frequency::Quarterly, 4.0)] {
        let (b, s) = mk(0.06, f, DayCount::Thirty360US, d(2020, 1, 15), d(2030, 1, 15));
        let _ = n;
        let c = clean_price_from_yield(&b, &s, d(2020, 1, 15), 0.06);
        close(c, 100.0, 1e-9);
        close(accrued_interest(&b, &s, d(2020, 1, 15)), 0.0, 1e-12);
    }
}

#[test]
fn golden_5pct_10y_semi_at_6pct() {
    let (b, s) = mk(0.05, Frequency::SemiAnnual, DayCount::Thirty360US, d(2020, 1, 15), d(2030, 1, 15));
    let i: f64 = 0.03;
    let exact = 2.5 * (1.0 - (1.0 + i).powi(-20)) / i + 100.0 * (1.0 + i).powi(-20);
    close(exact, 92.5613, 1e-3);
    close(clean_price_from_yield(&b, &s, d(2020, 1, 15), 0.06), exact, 1e-9);
    close(dirty_price_from_yield(&b, &s, d(2020, 1, 15), 0.06), exact, 1e-9);
    // On a later coupon date (5 years in) the same closed form with n=10.
    let ex10 = 2.5 * (1.0 - (1.0 + i).powi(-10)) / i + 100.0 * (1.0 + i).powi(-10);
    close(clean_price_from_yield(&b, &s, d(2025, 1, 15), 0.06), ex10, 1e-9);
}

#[test]
fn zero_coupon_closed_form() {
    let (b, s) = mk(0.0, Frequency::AtMaturity, DayCount::Act365F, d(2024, 1, 1), d(2029, 1, 1));
    let settle = d(2024, 1, 1);
    let t = 1827.0 / 365.0; // days 2024-01-01 -> 2029-01-01
    let p = dirty_price_from_yield(&b, &s, settle, 0.04);
    close(p, 100.0 * 1.04f64.powf(-t), 1e-9);
    close(accrued_interest(&b, &s, settle), 0.0, 1e-15);
    let y = yield_from_clean_price(&b, &s, settle, p).unwrap();
    close(y, 0.04, 1e-11);
    let r = risk(&b, &s, settle, 0.04);
    close(r.macaulay, t, 1e-9);
    close(r.modified, t / 1.04, 1e-9);
    close(r.convexity, t * (t + 1.0) / 1.04f64.powi(2), 1e-8);
}

#[test]
fn accrued_30_360_and_act_act() {
    // 6% semi, coupon dates Jan 15 / Jul 15; settle Apr 15 -> 90 days 30/360 => 3 months = 1.5
    let (b, s) = mk(0.06, Frequency::SemiAnnual, DayCount::Thirty360US, d(2020, 1, 15), d(2030, 1, 15));
    close(accrued_interest(&b, &s, d(2021, 4, 15)), 6.0 * 90.0 / 360.0, 1e-12);
    // ACT/ACT ICMA: Jan15 -> Apr 15 2021 = 90 days of 181 (Jan15..Jul15 = 181 days)
    let (b2, s2) = mk(0.06, Frequency::SemiAnnual, DayCount::ActActICMA, d(2020, 1, 15), d(2030, 1, 15));
    close(accrued_interest(&b2, &s2, d(2021, 4, 15)), 3.0 * 90.0 / 181.0, 1e-12);
    // ACT/ACT ISDA annual, Jan 1 -> Jul 2 2021: 182 days / 365
    let (b3, s3) = mk(0.05, Frequency::Annual, DayCount::ActActISDA, d(2020, 1, 1), d(2030, 1, 1));
    close(accrued_interest(&b3, &s3, d(2021, 7, 2)), 5.0 * 182.0 / 365.0, 1e-12);
    // Coupon date => 0
    close(accrued_interest(&b, &s, d(2021, 7, 15)), 0.0, 1e-12);
}

#[test]
fn clean_plus_accrued_is_dirty() {
    let (b, s) = mk(0.07, Frequency::SemiAnnual, DayCount::ActActICMA, d(2020, 3, 10), d(2032, 3, 10));
    for &st in &[d(2021, 5, 3), d(2023, 1, 9), d(2025, 9, 10), d(2031, 12, 31)] {
        let a = accrued_interest(&b, &s, st);
        let dirty = dirty_price_from_yield(&b, &s, st, 0.055);
        let clean = clean_price_from_yield(&b, &s, st, 0.055);
        close(clean + a, dirty, 1e-12);
        assert!(a >= 0.0 && a < 3.6);
    }
}

#[test]
fn price_monotone_decreasing_in_yield() {
    let (b, s) = mk(0.05, Frequency::Quarterly, DayCount::Act360, d(2020, 1, 31), d(2035, 1, 31));
    let st = d(2022, 6, 17);
    let mut prev = f64::INFINITY;
    let mut y = -0.05;
    while y < 0.4 {
        let p = clean_price_from_yield(&b, &s, st, y);
        assert!(p < prev);
        prev = p;
        y += 0.005;
    }
}

#[test]
fn yield_roundtrip_random_bonds() {
    let mut r = Lcg(12345);
    let freqs = [Frequency::Annual, Frequency::SemiAnnual, Frequency::Quarterly, Frequency::Monthly, Frequency::AtMaturity];
    let dcs = [
        DayCount::Thirty360US,
        DayCount::Thirty360E,
        DayCount::Act360,
        DayCount::Act365F,
        DayCount::ActActISDA,
        DayCount::ActActICMA,
    ];
    let mut n = 0;
    for _ in 0..600 {
        let freq = freqs[(r.next() * 5.0) as usize % 5];
        let dc = dcs[(r.next() * 6.0) as usize % 6];
        let issue = d(2015 + (r.next() * 8.0) as i32, 1 + (r.next() * 12.0) as u32, 1 + (r.next() * 28.0) as u32);
        let years = 1.0 + r.next() * 39.0;
        let mat = issue.add_days((years * 365.25) as i32);
        let coupon = if freq == Frequency::AtMaturity { 0.0 } else { r.next() * 0.15 };
        let (b, s) = mk(coupon, freq, dc, issue, mat);
        let settle = issue.add_days((r.next() * (years * 365.25 - 5.0)) as i32);
        // yields from -2% to 40%
        let y = -0.02 + r.next() * 0.42;
        let clean = clean_price_from_yield(&b, &s, settle, y);
        if clean <= 0.0 {
            continue;
        }
        let y2 = yield_from_clean_price(&b, &s, settle, clean).unwrap();
        // Price-insensitive extremes are not identifiable to 1e-10 in yield; check price too.
        let p2 = clean_price_from_yield(&b, &s, settle, y2);
        assert!((p2 - clean).abs() < 1e-9 * clean.max(1.0), "price mismatch");
        assert!((y2 - y).abs() < 1e-10, "{:?} {:?} settle {settle} y {y} y2 {y2}", freq, dc);
        n += 1;
    }
    assert!(n > 500);
}

#[test]
fn dv01_vs_bump_and_convexity_vs_fd() {
    let (b, s) = mk(0.045, Frequency::SemiAnnual, DayCount::ActActICMA, d(2020, 2, 15), d(2040, 2, 15));
    let st = d(2024, 6, 3);
    let y = 0.052;
    let r = risk(&b, &s, st, y);
    let p = |y: f64| dirty_price_from_yield(&b, &s, st, y);
    let bump = p(y) - p(y + 1e-4);
    close(r.dv01, bump, 2e-3 * r.dv01); // forward bump has O(h) convexity error
    let central = p(y - 5e-5) - p(y + 5e-5);
    close(r.dv01, central, 1e-7);
    let h = 1e-4;
    let fd = (p(y + h) - 2.0 * p(y) + p(y - h)) / (h * h) / p(y);
    close(r.convexity, fd, 1e-3 * fd.abs());
    // modified duration vs finite difference
    let md = -(p(y + 1e-6) - p(y - 1e-6)) / (2e-6) / p(y);
    close(r.modified, md, 1e-6);
    close(r.modified, r.macaulay / (1.0 + y / 2.0), 1e-12);
    close(r.dv01, r.modified * p(y) * 1e-4, 1e-10);
    close(price_yield_elasticity(&b, &s, st, y), -r.modified * y, 1e-12);
}

#[test]
fn solver_failure() {
    let (b, s) = mk(0.05, Frequency::SemiAnnual, DayCount::Thirty360US, d(2020, 1, 15), d(2030, 1, 15));
    let st = d(2020, 1, 15);
    for bad in [-5.0, 0.0, f64::NAN] {
        assert!(matches!(yield_from_clean_price(&b, &s, st, bad), Err(Error::NoConvergence(_))));
    }
    // Absurdly high price (needs yield below -0.99*f)
    assert!(matches!(yield_from_clean_price(&b, &s, st, 1.0e50), Err(Error::NoConvergence(_))));
    // Absurdly low price (needs yield above 1000%)
    assert!(matches!(yield_from_clean_price(&b, &s, st, 1.0e-6), Err(Error::NoConvergence(_))));
    // After maturity: nothing to price
    assert!(yield_from_clean_price(&b, &s, d(2031, 1, 1), 100.0).is_err());
}

#[test]
fn par_and_negative_yield_deep_discount() {
    let (b, s) = mk(0.0, Frequency::SemiAnnual, DayCount::Thirty360US, d(2020, 1, 15), d(2060, 1, 15));
    let st = d(2020, 1, 15);
    let p = clean_price_from_yield(&b, &s, st, 0.08);
    assert!(p < 5.0);
    close(yield_from_clean_price(&b, &s, st, p).unwrap(), 0.08, 1e-11);
    let p = clean_price_from_yield(&b, &s, st, -0.01);
    assert!(p > 100.0);
    close(yield_from_clean_price(&b, &s, st, p).unwrap(), -0.01, 1e-11);
}

#[test]
fn stub_period() {
    // Issue 2020-03-01, maturity 2025-01-15 semiannual -> short front stub (Jan15 back: first coupon 2020-07-15).
    let (b, s) = mk(0.06, Frequency::SemiAnnual, DayCount::ActActICMA, d(2020, 3, 1), d(2025, 1, 15));
    assert!(s.flows.len() >= 9);
    let st = d(2020, 5, 10);
    let a = accrued_interest(&b, &s, st);
    // 70 days accrued of regular ref period 2020-01-15..2020-07-15 (182 days)
    close(a, 3.0 * 70.0 / 182.0, 1e-12);
    assert!(a > 0.0);
    for &y in &[-0.01, 0.0, 0.03, 0.06, 0.2] {
        let clean = clean_price_from_yield(&b, &s, st, y);
        let y2 = yield_from_clean_price(&b, &s, st, clean).unwrap();
        close(y, y2, 1e-10);
    }
    // w manual check (street DSC/E): remaining days / REGULAR reference period (Jan15..Jul15), not the
    // shortened stub (Mar1..Jul15). [Corrected: earlier version divided by the stub length.]
    let f0 = &s.flows[0];
    let w = st.days_until(f0.period_end) as f64 / f0.ref_start.days_until(f0.ref_end) as f64;
    let y: f64 = 0.05;
    let v: f64 = 1.0 / (1.0 + y / 2.0);
    let mut pv = 0.0;
    for (k, c) in s.flows.iter().enumerate() {
        pv += (c.coupon + c.principal) * v.powf(w + k as f64);
    }
    close(dirty_price_from_yield(&b, &s, st, y), pv, 1e-9);
}

#[test]
fn amortizing_bond() {
    let mut b = Bond {
        id: "A".into(),
        face: 100.0,
        coupon_rate: 0.06,
        issue_date: d(2020, 1, 15),
        maturity: d(2023, 1, 15),
        freq: Frequency::SemiAnnual,
        day_count: DayCount::Thirty360US,
        bdc: BusinessDayConv::Unadjusted,
        first_coupon: None,
        amortization: vec![(d(2021, 1, 15), 0.25), (d(2022, 1, 15), 0.25)],
    };
    b.face = 100.0;
    let s = build_schedule(&b, &Calendar::weekends_only()).unwrap();
    let st = d(2020, 1, 15);
    // Closed form: coupons on outstanding notional (100,100,75,75,50,50), principal 25,25,50 at Jan21, Jan22, Jan23.
    let v = 1.0 / 1.03f64;
    let cfs = [3.0, 3.0 + 25.0, 2.25, 2.25 + 25.0, 1.5, 1.5 + 50.0];
    // note: flow at Jan21 repays 25 and coupon 3 (notional 100 during that period)
    let mut pv = 0.0;
    for (k, c) in cfs.iter().enumerate() {
        pv += c * v.powi(k as i32 + 1);
    }
    close(dirty_price_from_yield(&b, &s, st, 0.06), pv, 1e-9);
    // par at coupon yield => 100
    close(clean_price_from_yield(&b, &s, st, 0.06), 100.0, 1e-9);
    // accrued after amortization is on reduced notional
    let a = accrued_interest(&b, &s, d(2021, 4, 15));
    close(a, 0.06 * 75.0 * 0.25, 1e-12);
    let y = yield_from_clean_price(&b, &s, d(2021, 4, 15), clean_price_from_yield(&b, &s, d(2021, 4, 15), 0.031)).unwrap();
    close(y, 0.031, 1e-11);
}

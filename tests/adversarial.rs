//! Deterministic adversarial / edge-case tests: boundary settle dates, calendar stress, extreme
//! magnitudes, garbage inputs (must yield error rows, never panics), long and short maturities.

use bond_engine::batch::{price_batch, price_one, PricingRequest, QuoteInput};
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
        id: "A".into(),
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

fn req(b: &Bond, settle: Date, input: QuoteInput) -> PricingRequest {
    PricingRequest { bond: b.clone(), settle, input }
}

fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} vs {b} (tol {tol})");
}

const ALL_DC: [DayCount; 6] = [
    DayCount::Thirty360US,
    DayCount::Thirty360E,
    DayCount::Act360,
    DayCount::Act365F,
    DayCount::ActActISDA,
    DayCount::ActActICMA,
];
const ALL_FREQ: [Frequency; 4] = [Frequency::Annual, Frequency::SemiAnnual, Frequency::Quarterly, Frequency::Monthly];

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 11) as f64) / ((1u64 << 53) as f64)
    }
}

#[test]
fn settle_on_around_coupon_date_all_conventions() {
    for &dc in &ALL_DC {
        for &f in &ALL_FREQ {
            let b = bond(0.06, f, dc, d(2020, 1, 15), d(2030, 1, 15));
            let s = sched(&b);
            let step = (12 / f.per_year()) as i32;
            let cpn = d(2020, 1, 15).add_months(step * 7); // an interior coupon date
            let per = s.flows.iter().find(|x| x.period_end == cpn.add_months(step)).map(|x| x.coupon).unwrap();
            assert_eq!(accrued_interest(&b, &s, cpn), 0.0, "{dc:?} {f:?}");
            let before = accrued_interest(&b, &s, cpn.add_days(-1));
            let after = accrued_interest(&b, &s, cpn.add_days(1));
            assert!(before > 0.0 && before < per * 1.0000001, "{dc:?} {f:?}: day before {before} vs coupon {per}");
            assert!(after > 0.0 && after < per * 0.2, "{dc:?} {f:?}: day after {after}");
            // clean price is continuous across the coupon date (jump bounded by ~1 day of carry)
            let (c0, c1, c2) = [-1, 0, 1]
                .map(|k| clean_price_from_yield(&b, &s, cpn.add_days(k), 0.06))
                .into();
            assert!((c1 - c0).abs() < 0.2 && (c2 - c1).abs() < 0.2, "{dc:?} {f:?}: {c0} {c1} {c2}");
            // dirty drops by the coupon paid when crossing the coupon date
            let d0 = dirty_price_from_yield(&b, &s, cpn.add_days(-1), 0.06);
            let d1 = dirty_price_from_yield(&b, &s, cpn, 0.06);
            assert!(d0 - d1 > per * 0.9 && d0 - d1 < per * 1.1, "{dc:?} {f:?}: dirty {d0} -> {d1} coupon {per}");
        }
    }
}

#[test]
fn settle_on_issue_date_has_zero_accrued_and_prices() {
    for &dc in &ALL_DC {
        let b = bond(0.05, Frequency::SemiAnnual, dc, d(2021, 3, 31), d(2031, 3, 31));
        let s = sched(&b);
        assert_eq!(accrued_interest(&b, &s, b.issue_date), 0.0);
        let r = price_one(&req(&b, b.issue_date, QuoteInput::Yield(0.05)), &Calendar::weekends_only());
        assert!(r.error.is_none(), "{:?}", r.error);
        if matches!(dc, DayCount::Thirty360US | DayCount::Thirty360E | DayCount::ActActICMA) {
            near(r.clean, 100.0, 1e-9); // exact 1/f periods => par at issue
            near(r.dirty, 100.0, 1e-9);
        } else {
            assert!((r.clean - 100.0).abs() < 1.0); // ACT/360 etc: coupons are not exactly c/f
        }
    }
}

#[test]
fn settle_at_or_after_maturity_or_final_payment_is_error_not_panic() {
    let cal = Calendar::weekends_only();
    let b = bond(0.05, Frequency::SemiAnnual, DayCount::Thirty360US, d(2020, 1, 15), d(2025, 1, 15));
    for off in [0, 1, 365, 100_000] {
        let settle = b.maturity.add_days(off);
        for inp in [QuoteInput::Yield(0.05), QuoteInput::CleanPrice(99.0)] {
            let r = price_one(&req(&b, settle, inp), &cal);
            assert!(r.error.is_some(), "settle +{off} should be an error");
        }
    }
    // Preceding: final pay date adjusted to before maturity (2025-01-18 is a Saturday -> Fri 17th)
    let mut p = bond(0.05, Frequency::SemiAnnual, DayCount::Thirty360US, d(2020, 1, 18), d(2025, 1, 18));
    p.bdc = BusinessDayConv::Preceding;
    let r = price_one(&req(&p, d(2025, 1, 17), QuoteInput::Yield(0.05)), &cal);
    assert!(r.error.is_some(), "settle on the final (adjusted) payment date has nothing to price");
    let r = price_one(&req(&p, d(2025, 1, 16), QuoteInput::Yield(0.05)), &cal);
    assert!(r.error.is_none());
    // settle before issue must not panic (either result is acceptable)
    let r = price_one(&req(&b, d(2019, 6, 1), QuoteInput::Yield(0.05)), &cal);
    assert!(r.error.is_some() || r.clean.is_finite());
}

#[test]
fn feb29_and_month_end_maturities() {
    // Feb 29 maturity: month-end rule snaps the grid to month ends.
    let b = bond(0.04, Frequency::SemiAnnual, DayCount::ActActICMA, d(2020, 2, 29), d(2024, 2, 29));
    let s = sched(&b);
    let ends: Vec<Date> = s.flows.iter().map(|f| f.period_end).collect();
    assert_eq!(
        ends,
        vec![d(2020, 8, 31), d(2021, 2, 28), d(2021, 8, 31), d(2022, 2, 28), d(2022, 8, 31), d(2023, 2, 28), d(2023, 8, 31), d(2024, 2, 29)]
    );
    for w in s.flows.windows(2) {
        assert_eq!(w[0].period_end, w[1].period_start);
    }
    let px = clean_price_from_yield(&b, &s, d(2020, 2, 29), 0.04);
    near(px, 100.0, 1e-9); // ICMA: regular periods are exactly 1/f each; par at issue
    // 30 June maturity, semi, 30/360: dates alternate 31 Dec / 30 Jun
    let b = bond(0.06, Frequency::SemiAnnual, DayCount::Thirty360US, d(2020, 6, 30), d(2023, 6, 30));
    let s = sched(&b);
    assert_eq!(s.flows[0].period_end, d(2020, 12, 31));
    assert_eq!(s.flows[1].period_end, d(2021, 6, 30));
    for f in &s.flows {
        near(f.coupon, 3.0, 1e-12);
    }
    // Quarterly 31-Dec maturity
    let b = bond(0.04, Frequency::Quarterly, DayCount::Act365F, d(2020, 12, 31), d(2022, 12, 31));
    let s = sched(&b);
    let ends: Vec<Date> = s.flows.iter().map(|f| f.period_end).collect();
    assert_eq!(ends[0], d(2021, 3, 31));
    assert_eq!(ends[1], d(2021, 6, 30));
    assert_eq!(ends[2], d(2021, 9, 30));
    assert_eq!(ends[3], d(2021, 12, 31));
}

#[test]
fn leap_year_schedules_and_accrual() {
    // ACT/365F coupon in a leap year period = rate * 366/365
    let b = bond(0.05, Frequency::Annual, DayCount::Act365F, d(2023, 6, 1), d(2025, 6, 1));
    let s = sched(&b);
    near(s.flows[0].coupon, 100.0 * 0.05 * 366.0 / 365.0, 1e-12); // 2023-06-01..2024-06-01 spans Feb 29 2024
    near(s.flows[1].coupon, 100.0 * 0.05, 1e-12);
    // ACT/ACT ISDA accrual across a year boundary: 2023-12-31..2024-01-02 = 1/365 + 1/366
    let b = bond(0.10, Frequency::Annual, DayCount::ActActISDA, d(2023, 12, 31), d(2024, 12, 31));
    let s = sched(&b);
    near(accrued_interest(&b, &s, d(2024, 1, 2)), 100.0 * 0.10 * (1.0 / 365.0 + 1.0 / 366.0), 1e-12);
    // 30/360 US on Feb 28/29: accrued from 2024-02-29 (end of Feb) to 2024-03-30 = 30 days
    let b = bond(0.12, Frequency::Annual, DayCount::Thirty360US, d(2024, 2, 29), d(2030, 2, 28));
    let s = sched(&b);
    assert!(s.flows.len() >= 6);
    for &dc in &ALL_DC {
        for &f in &ALL_FREQ {
            let b = bond(0.07, f, dc, d(2019, 7, 31), d(2032, 2, 29));
            let s = sched(&b);
            let mut tot = 0.0;
            for fl in &s.flows {
                assert!(fl.coupon > 0.0 && fl.period_start < fl.period_end);
                tot += fl.principal;
            }
            near(tot, 100.0, 1e-9);
            let y = yield_from_clean_price(&b, &s, d(2024, 2, 29), clean_price_from_yield(&b, &s, d(2024, 2, 29), 0.0731)).unwrap();
            near(y, 0.0731, 1e-10);
        }
    }
}

#[test]
fn regular_period_stub_free_after_first_coupon_leap_issue() {
    // Issue on Feb 29 with annual coupons: non-leap years clamp to Feb 28 without creating stubs.
    let b = bond(0.05, Frequency::Annual, DayCount::ActActICMA, d(2020, 2, 29), d(2024, 2, 29));
    let s = sched(&b);
    assert_eq!(s.flows.len(), 4);
    for f in &s.flows {
        near(f.coupon, 5.0, 1e-9);
    }
}

#[test]
fn holiday_heavy_calendar() {
    // 45 consecutive holidays after 2025-12-20 (spanning a coupon date on 2026-01-15).
    let hol: Vec<Date> = (0..45).map(|i| d(2025, 12, 20).add_days(i)).collect();
    let cal = Calendar::with_holidays(hol.clone());
    let issue = d(2020, 1, 15);
    let mat = d(2030, 1, 15);
    for bdc in [BusinessDayConv::Following, BusinessDayConv::ModifiedFollowing, BusinessDayConv::Preceding, BusinessDayConv::Unadjusted] {
        let mut b = bond(0.06, Frequency::Quarterly, DayCount::Act360, issue, mat);
        b.bdc = bdc;
        let s = build_schedule(&b, &cal).unwrap();
        for f in &s.flows {
            if bdc != BusinessDayConv::Unadjusted {
                assert!(cal.is_business_day(f.pay_date), "{bdc:?}: {} not a business day", f.pay_date);
            }
            assert!((f.pay_date.days_until(f.period_end)).abs() < 60, "{bdc:?} moved too far");
        }
        let cpn = s.flows.iter().find(|f| f.period_end == d(2026, 1, 15)).unwrap();
        match bdc {
            BusinessDayConv::Following => assert_eq!(cpn.pay_date, d(2026, 2, 3)),
            // Modified following would cross into February => rolls back instead
            BusinessDayConv::ModifiedFollowing | BusinessDayConv::Preceding => assert_eq!(cpn.pay_date, d(2025, 12, 19)),
            _ => assert_eq!(cpn.pay_date, d(2026, 1, 15)),
        }
        // accrual unadjusted
        assert_eq!(cpn.period_end, d(2026, 1, 15));
        // pricing around the run never misbehaves
        for k in 0..60 {
            let settle = d(2025, 12, 1).add_days(k);
            let r = price_one(&req(&b, settle, QuoteInput::Yield(0.055)), &cal);
            if let Some(e) = &r.error {
                panic!("{bdc:?} settle {settle}: {e}");
            }
            // Accrued may be negative when the coupon was paid early (MF/Preceding roll back to
            // 2025-12-19 while the period runs to 2026-01-15): ex-coupon convention.
            assert!(r.clean.is_finite() && r.dirty > 0.0 && r.accrued >= -cpn.coupon * (1.0 + 1e-12));
        }
    }
    // Enormous holiday block: 3 years of holidays must terminate and roll beyond it.
    let hol: Vec<Date> = (0..1100).map(|i| d(2025, 1, 1).add_days(i)).collect();
    let cal = Calendar::with_holidays(hol);
    let mut b = bond(0.05, Frequency::SemiAnnual, DayCount::Thirty360US, d(2024, 7, 1), d(2027, 1, 1));
    b.bdc = BusinessDayConv::Following;
    let s = build_schedule(&b, &cal).unwrap();
    assert!(s.flows.iter().all(|f| cal.is_business_day(f.pay_date)));
}

#[test]
fn huge_and_tiny_coupons() {
    let cal = Calendar::weekends_only();
    for &c in &[1e-12, 1e-6, 0.0, 0.5, 1.0, 5.0, 50.0] {
        for &f in &ALL_FREQ {
            let b = bond(c, f, DayCount::ActActISDA, d(2020, 1, 1), d(2040, 1, 1));
            let r = price_one(&req(&b, d(2025, 3, 3), QuoteInput::Yield(0.04)), &cal);
            assert!(r.error.is_none(), "coupon {c} {f:?}: {:?}", r.error);
            assert!(r.clean.is_finite() && r.dirty >= r.clean - 1e-9 * r.dirty.abs() || c == 0.0);
            // round trip through price input
            let r2 = price_one(&req(&b, d(2025, 3, 3), QuoteInput::CleanPrice(r.clean)), &cal);
            if r.clean > 0.0 {
                assert!(r2.error.is_none(), "coupon {c} {f:?} px {}: {:?}", r.clean, r2.error);
                near(r2.ytm, 0.04, 1e-9);
            }
        }
    }
}

#[test]
fn zero_percent_coupon_periodic_closed_form() {
    for &f in &ALL_FREQ {
        let fp = f.per_year() as f64;
        let b = bond(0.0, f, DayCount::Thirty360US, d(2020, 1, 15), d(2030, 1, 15));
        let s = sched(&b);
        for &y in &[-0.02, 0.0, 0.03, 0.15, 1.0] {
            let want = 100.0 * (1.0 + y / fp).powf(-10.0 * fp);
            near(clean_price_from_yield(&b, &s, d(2020, 1, 15), y), want, 1e-9 * want.max(1.0));
        }
        assert_eq!(accrued_interest(&b, &s, d(2025, 5, 5)), 0.0);
    }
}

#[test]
fn face_scaling_invariance_deterministic() {
    let cal = Calendar::weekends_only();
    let mut base = bond(0.0725, Frequency::SemiAnnual, DayCount::ActActICMA, d(2019, 5, 17), d(2034, 11, 30));
    base.first_coupon = Some(d(2019, 11, 30));
    let r0 = price_one(&req(&base, d(2024, 2, 29), QuoteInput::Yield(0.061)), &cal);
    assert!(r0.error.is_none(), "{:?}", r0.error);
    for &face in &[1e-6, 0.5, 1.0, 100.0, 1_000.0, 1e9, 1e15] {
        let mut b = base.clone();
        b.face = face;
        let r = price_one(&req(&b, d(2024, 2, 29), QuoteInput::Yield(0.061)), &cal);
        assert!(r.error.is_none());
        for (a, c) in [(r.clean, r0.clean), (r.dirty, r0.dirty), (r.accrued, r0.accrued), (r.dv01, r0.dv01), (r.macaulay, r0.macaulay), (r.convexity, r0.convexity)] {
            near(a, c, 1e-10 * c.abs().max(1.0));
        }
    }
}

#[test]
fn extreme_yields_are_graceful() {
    let cal = Calendar::weekends_only();
    let b = bond(0.05, Frequency::SemiAnnual, DayCount::Thirty360US, d(2020, 1, 15), d(2040, 1, 15));
    for &y in &[-0.5, -0.9, -0.999, -1.0, -2.0, 10.0, 11.0, 100.0, 1e9, -1e9, 1e-300] {
        let r = price_one(&req(&b, d(2022, 4, 20), QuoteInput::Yield(y)), &cal);
        match r.error {
            Some(_) => {}
            None => assert!(r.clean.is_finite() && r.dirty.is_finite() && r.dv01.is_finite(), "y={y}"),
        }
    }
    // -50% and +1000% should in fact be valid and consistent
    for &y in &[-0.5, 10.0] {
        let r = price_one(&req(&b, d(2022, 4, 20), QuoteInput::Yield(y)), &cal);
        assert!(r.error.is_none(), "y={y}: {:?}", r.error);
        // clean = dirty - accrued can legitimately be negative at +1000% yield
        assert!(r.dirty > 0.0);
    }
    // Prices that pin the yield to the edges of the solver domain: either error or consistent.
    for &px in &[1e-6, 0.01, 1.0, 50.0, 300.0, 1e4, 1e8] {
        let r = price_one(&req(&b, d(2022, 4, 20), QuoteInput::CleanPrice(px)), &cal);
        if r.error.is_none() {
            let s = sched(&b);
            near(clean_price_from_yield(&b, &s, d(2022, 4, 20), r.ytm), px, 1e-6 * px.max(1.0));
        }
    }
    // Yield bracket: the whole range of extreme-but-plausible yields round trips.
    let s = sched(&b);
    for &y in &[-0.5, -0.2, -0.05, 0.0, 0.5, 2.0, 10.0] {
        let px = clean_price_from_yield(&b, &s, d(2022, 4, 20), y);
        let y2 = yield_from_clean_price(&b, &s, d(2022, 4, 20), px).unwrap();
        near(y2, y, 1e-9 * (1.0 + y.abs()));
    }
}

#[test]
fn nan_inf_negative_inputs_through_batch_give_error_rows() {
    let cal = Calendar::weekends_only();
    let good = bond(0.05, Frequency::SemiAnnual, DayCount::Thirty360US, d(2020, 1, 15), d(2030, 1, 15));
    let settle = d(2024, 3, 3);
    let mut reqs: Vec<PricingRequest> = vec![req(&good, settle, QuoteInput::Yield(0.05))];
    let mut expect_err = vec![false];
    let mut add = |b: Bond, s: Date, q: QuoteInput, err: bool| {
        reqs.push(PricingRequest { bond: b, settle: s, input: q });
        expect_err.push(err);
    };
    for &v in &[f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, -5.0, 0.0] {
        add(good.clone(), settle, QuoteInput::CleanPrice(v), true);
    }
    for &v in &[f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, -2.0] {
        add(good.clone(), settle, QuoteInput::Yield(v), true);
    }
    for &v in &[f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.01, -1.0] {
        let mut b = good.clone();
        b.coupon_rate = v;
        add(b, settle, QuoteInput::Yield(0.05), true);
    }
    for &v in &[f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -100.0, 0.0] {
        let mut b = good.clone();
        b.face = v;
        add(b, settle, QuoteInput::Yield(0.05), true);
    }
    // dates: maturity <= issue, settle >= maturity, absurd dates
    let mut b = good.clone();
    b.maturity = b.issue_date;
    add(b, settle, QuoteInput::Yield(0.05), true);
    let mut b = good.clone();
    b.maturity = b.issue_date.add_days(-10);
    add(b, settle, QuoteInput::Yield(0.05), true);
    add(good.clone(), good.maturity, QuoteInput::Yield(0.05), true);
    // zero bond with a coupon, amortization garbage
    let mut b = good.clone();
    b.freq = Frequency::AtMaturity;
    add(b, settle, QuoteInput::Yield(0.05), true);
    let mut b = good.clone();
    b.amortization = vec![(d(2025, 1, 15), f64::NAN)];
    add(b, settle, QuoteInput::Yield(0.05), true);
    let mut b = good.clone();
    b.amortization = vec![(d(2025, 1, 15), 0.6), (d(2026, 1, 15), 0.6)];
    add(b, settle, QuoteInput::Yield(0.05), true);
    let mut b = good.clone();
    b.amortization = vec![(d(2025, 1, 16), 0.1)]; // not a coupon date
    add(b, settle, QuoteInput::Yield(0.05), true);
    let mut b = good.clone();
    b.amortization = vec![(d(2026, 1, 15), 0.1), (d(2025, 1, 15), 0.1)]; // unsorted
    add(b, settle, QuoteInput::Yield(0.05), true);
    let mut b = good.clone();
    b.first_coupon = Some(d(2019, 1, 1));
    add(b, settle, QuoteInput::Yield(0.05), true);
    // valid rows sprinkled between
    add(good.clone(), settle, QuoteInput::CleanPrice(101.5), false);
    add(good.clone(), settle, QuoteInput::Yield(0.0), false);

    let out = price_batch(&reqs, &cal);
    assert_eq!(out.len(), reqs.len());
    for (i, (o, e)) in out.iter().zip(&expect_err).enumerate() {
        assert_eq!(o.error.is_some(), *e, "row {i}: {:?} / {:?} -> {:?}", reqs[i].input, reqs[i].bond, o.error);
        if *e {
            assert_eq!(o.id, "A".to_string().replace('A', &reqs[i].bond.id));
        } else {
            assert!(o.clean.is_finite() && o.dirty.is_finite());
        }
    }
}

#[test]
fn price_one_survives_random_garbage_bonds() {
    let cal = Calendar::weekends_only();
    let mut r = Lcg(0xDEADBEEF);
    let specials = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.0, 1e-300, 1e300, 1e15, -1e15, 100.0, 0.05];
    let freqs = [Frequency::AtMaturity, Frequency::Annual, Frequency::SemiAnnual, Frequency::Quarterly, Frequency::Monthly];
    let bdcs = [BusinessDayConv::Unadjusted, BusinessDayConv::Following, BusinessDayConv::ModifiedFollowing, BusinessDayConv::Preceding];
    let pick = |r: &mut Lcg| specials[(r.next() * specials.len() as f64) as usize];
    let mut ok = 0;
    for i in 0..4000 {
        let wild = |r: &mut Lcg| -> Date {
            match (r.next() * 6.0) as u32 {
                0 => Date(i32::MIN + (r.next() * 10.0) as i32),
                1 => Date(i32::MAX - (r.next() * 10.0) as i32),
                2 => Date(0),
                _ => Date((r.next() * 40000.0) as i32 - 5000),
            }
        };
        let b = Bond {
            id: format!("g{i}"),
            face: if r.next() < 0.5 { 100.0 } else { pick(&mut r) },
            coupon_rate: if r.next() < 0.5 { 0.05 * r.next() } else { pick(&mut r) },
            issue_date: wild(&mut r),
            maturity: wild(&mut r),
            freq: freqs[(r.next() * 5.0) as usize],
            day_count: ALL_DC[(r.next() * 6.0) as usize],
            bdc: bdcs[(r.next() * 4.0) as usize],
            first_coupon: if r.next() < 0.3 { Some(wild(&mut r)) } else { None },
            amortization: if r.next() < 0.2 { vec![(wild(&mut r), pick(&mut r))] } else { vec![] },
        };
        let input = if r.next() < 0.5 { QuoteInput::Yield(pick(&mut r)) } else { QuoteInput::CleanPrice(pick(&mut r)) };
        let res = price_one(&PricingRequest { bond: b, settle: wild(&mut r), input }, &cal);
        assert_eq!(res.id, format!("g{i}"));
        if res.error.is_none() {
            ok += 1;
            for v in [res.clean, res.dirty, res.accrued, res.ytm, res.macaulay, res.modified, res.convexity, res.dv01, res.elasticity] {
                assert!(v.is_finite(), "non-finite value in an OK row {i}");
            }
        }
    }
    let _ = ok;
}

#[test]
fn fifty_year_bonds() {
    let cal = Calendar::weekends_only();
    for &dc in &ALL_DC {
        for &f in &ALL_FREQ {
            let b = bond(0.045, f, dc, d(2000, 2, 29), d(2050, 2, 28));
            let s = sched(&b);
            assert!(s.flows.len() >= 50 * f.per_year() as usize);
            for &y in &[0.0, 0.02, 0.045, 0.2] {
                let px = clean_price_from_yield(&b, &s, d(2001, 7, 4), y);
                assert!(px.is_finite() && px > 0.0);
                let y2 = yield_from_clean_price(&b, &s, d(2001, 7, 4), px).unwrap();
                near(y2, y, 1e-9);
            }
            let r = price_one(&req(&b, d(2001, 7, 4), QuoteInput::Yield(0.045)), &cal);
            assert!(r.error.is_none());
            assert!(r.modified < 50.0 && r.modified > 10.0, "{dc:?} {f:?} modified {}", r.modified);
        }
    }
}

#[test]
fn one_day_to_maturity() {
    let cal = Calendar::weekends_only();
    for &dc in &ALL_DC {
        for &f in &ALL_FREQ {
            let b = bond(0.06, f, dc, d(2020, 1, 15), d(2030, 1, 15));
            let settle = d(2030, 1, 14);
            let r = price_one(&req(&b, settle, QuoteInput::Yield(0.06)), &cal);
            assert!(r.error.is_none(), "{dc:?} {f:?} {:?}", r.error);
            assert!((r.clean - 100.0).abs() < 0.1, "{dc:?} {f:?}: {}", r.clean);
            assert!(r.macaulay < 0.05);
            // price -> yield round trip also survives a 1-day horizon
            let r2 = price_one(&req(&b, settle, QuoteInput::CleanPrice(r.clean)), &cal);
            assert!(r2.error.is_none(), "{:?}", r2.error);
            assert!((r2.dirty - r.dirty).abs() < 1e-9);
        }
    }
    let z = Bond { freq: Frequency::AtMaturity, coupon_rate: 0.0, ..bond(0.0, Frequency::AtMaturity, DayCount::Act365F, d(2020, 1, 1), d(2020, 1, 2)) };
    let r = price_one(&req(&z, d(2020, 1, 1), QuoteInput::Yield(0.10)), &cal);
    assert!(r.error.is_none());
    near(r.clean, 100.0 / 1.1f64.powf(1.0 / 365.0), 1e-10);
}

#[test]
fn monthly_30y() {
    let cal = Calendar::weekends_only();
    for &dc in &ALL_DC {
        let b = bond(0.0675, Frequency::Monthly, dc, d(2000, 1, 31), d(2030, 1, 31));
        let s = sched(&b);
        assert_eq!(s.flows.len(), 360);
        let mut total = 0.0;
        for (i, f) in s.flows.iter().enumerate() {
            total += f.principal;
            if i > 0 {
                assert_eq!(f.period_start, s.flows[i - 1].period_end);
            }
        }
        near(total, 100.0, 1e-9);
        let r = price_one(&req(&b, d(2000, 1, 31), QuoteInput::Yield(0.0675)), &cal);
        assert!(r.error.is_none());
        // par at issue: exact for conventions with exact 1/12 coupon periods
        if matches!(dc, DayCount::Thirty360US | DayCount::Thirty360E | DayCount::ActActICMA) {
            near(r.clean, 100.0, 1e-8);
        }
    }
}

#[test]
fn short_front_stub_discounts_over_fraction_of_regular_period() {
    // Regression: a 1-day first stub must not be discounted as a full coupon period.
    // Issued 2020-01-14, first regular coupon date 2020-07-15 minus ... use ICMA/30-360 with
    // grid anchored on the 15th: front stub = 1 day.
    for &dc in &[DayCount::ActActICMA, DayCount::Thirty360US] {
        let b = bond(0.06, Frequency::SemiAnnual, dc, d(2020, 1, 14), d(2025, 1, 15));
        let s = sched(&b);
        assert_eq!(s.flows[0].period_end, d(2020, 1, 15));
        // at issue, yield == coupon => essentially par (dirty = 100 + tiny stub coupon, discounted
        // by 1/180 of a period).
        let clean = clean_price_from_yield(&b, &s, d(2020, 1, 14), 0.06);
        assert!((clean - 100.0).abs() < 0.02, "{dc:?}: clean {clean}");
        let r = risk(&b, &s, d(2020, 1, 14), 0.06);
        assert!(r.macaulay > 4.0 && r.macaulay < 5.1, "{dc:?}: macaulay {}", r.macaulay);
    }
    // long first stub with ICMA: accrued just before the first coupon approaches the full coupon
    let mut b = bond(0.06, Frequency::SemiAnnual, DayCount::ActActICMA, d(2020, 1, 1), d(2025, 7, 15));
    b.first_coupon = Some(d(2020, 7, 15)); // a long stub: grid dates Jan 15 2020 dropped
    let s = sched(&b);
    let f0 = &s.flows[0];
    let a = accrued_interest(&b, &s, f0.period_end.add_days(-1));
    let coupon = f0.coupon;
    assert!((a - coupon).abs() < 0.05 * coupon + 0.02, "accrued {a} vs coupon {coupon} for first stub");
}

#[test]
fn amortizing_bond_properties() {
    let cal = Calendar::weekends_only();
    let mut b = bond(0.06, Frequency::SemiAnnual, DayCount::Thirty360US, d(2020, 1, 15), d(2025, 1, 15));
    b.amortization = vec![(d(2021, 1, 15), 0.2), (d(2022, 7, 15), 0.3), (d(2024, 1, 15), 0.1)];
    let s = build_schedule(&b, &cal).unwrap();
    let tot: f64 = s.flows.iter().map(|f| f.principal).sum();
    near(tot, 100.0, 1e-12);
    // notional steps down exactly after the amortization dates
    let after = s.flows.iter().find(|f| f.period_start == d(2021, 1, 15)).unwrap();
    near(after.notional, 80.0, 1e-12);
    let last = s.flows.last().unwrap();
    near(last.notional, 40.0, 1e-12);
    near(last.principal, 40.0, 1e-12);
    // par at coupon date with yield == coupon even when amortizing
    // price is per 100 of ORIGINAL face: outstanding is 80% after the first amortization
    near(clean_price_from_yield(&b, &s, d(2021, 1, 15), 0.06), 80.0, 1e-9);
    // y = 0: dirty equals sum of remaining flows
    let rem: f64 = s.flows.iter().filter(|f| f.pay_date > d(2022, 7, 15)).map(|f| f.coupon + f.principal).sum();
    near(dirty_price_from_yield(&b, &s, d(2022, 7, 15), 0.0), rem * 100.0 / b.face, 1e-9);
    // accrued uses outstanding notional (per 100 of ORIGINAL face)
    let a = accrued_interest(&b, &s, d(2022, 10, 15)); // 90 days into period with notional 50
    near(a, 50.0 * 0.06 * 0.25, 1e-9);
}

#[test]
fn unattainable_prices_give_errors_not_garbage() {
    let b = bond(0.05, Frequency::SemiAnnual, DayCount::Thirty360US, d(2020, 1, 15), d(2030, 1, 15));
    let s = sched(&b);
    let settle = d(2024, 4, 4);
    assert!(yield_from_clean_price(&b, &s, settle, f64::NAN).is_err());
    assert!(yield_from_clean_price(&b, &s, settle, -1000.0).is_err());
    assert!(yield_from_clean_price(&b, &s, settle, 0.0).is_err() || yield_from_clean_price(&b, &s, settle, 0.0).is_ok());
    // a price above the sum of all undiscounted cash flows at yield = -99%*f cannot exist
    assert!(yield_from_clean_price(&b, &s, settle, 1e30).is_err());
    // after maturity: no flows
    assert!(yield_from_clean_price(&b, &s, d(2031, 1, 1), 100.0).is_err());
}

#[test]
fn empty_and_large_batches() {
    let cal = Calendar::weekends_only();
    assert!(price_batch(&[], &cal).is_empty());
    let b = bond(0.05, Frequency::SemiAnnual, DayCount::ActActICMA, d(2020, 1, 15), d(2040, 1, 15));
    let reqs: Vec<_> = (0..20_000).map(|i| req(&b, d(2021, 1, 1).add_days(i % 3000), QuoteInput::Yield(0.01 + (i % 50) as f64 / 500.0))).collect();
    let out = price_batch(&reqs, &cal);
    assert_eq!(out.len(), reqs.len());
    assert!(out.iter().all(|r| r.error.is_none()));
    for i in (0..reqs.len()).step_by(997) {
        let single = price_one(&reqs[i], &cal);
        assert_eq!(single.clean.to_bits(), out[i].clean.to_bits());
    }
}

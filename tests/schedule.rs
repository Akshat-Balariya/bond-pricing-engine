use bond_engine::calendar::{BusinessDayConv, Calendar};
use bond_engine::date::Date;
use bond_engine::daycount::DayCount;
use bond_engine::error::Error;
use bond_engine::schedule::{build_schedule, Bond, Frequency, Schedule};

fn d(y: i32, m: u32, dd: u32) -> Date {
    Date::from_ymd(y, m, dd).unwrap()
}

fn bond(issue: Date, mat: Date, rate: f64, freq: Frequency, dc: DayCount) -> Bond {
    Bond {
        id: "T".into(),
        face: 1000.0,
        coupon_rate: rate,
        issue_date: issue,
        maturity: mat,
        freq,
        day_count: dc,
        bdc: BusinessDayConv::Unadjusted,
        first_coupon: None,
        amortization: vec![],
    }
}

fn build(b: &Bond) -> Schedule {
    build_schedule(b, &Calendar::weekends_only()).unwrap()
}

fn check_invariants(b: &Bond, s: &Schedule) {
    let f = &s.flows;
    assert!(!f.is_empty());
    assert_eq!(f[0].period_start, b.issue_date);
    assert_eq!(f.last().unwrap().period_end, b.maturity);
    let psum: f64 = f.iter().map(|c| c.principal).sum();
    assert!((psum - b.face).abs() < 1e-9, "principal sum {psum}");
    for w in f.windows(2) {
        assert!(w[0].pay_date <= w[1].pay_date);
        assert_eq!(w[0].period_end, w[1].period_start);
        assert!(w[0].notional >= w[1].notional);
    }
    for c in f {
        assert!(c.coupon >= 0.0 && c.principal >= 0.0);
        assert!(c.period_start < c.period_end);
        assert!(c.ref_start <= c.period_start && c.ref_end >= c.period_end || c.ref_end > c.ref_start);
    }
}

#[test]
fn frequency_parse() {
    use Frequency::*;
    for (s, f) in [
        ("annual", Annual), ("1", Annual), ("A", Annual),
        ("semi", SemiAnnual), ("SemiAnnual", SemiAnnual), ("semi-annual", SemiAnnual), ("2", SemiAnnual), ("s", SemiAnnual),
        ("quarterly", Quarterly), ("4", Quarterly), ("Q", Quarterly),
        ("monthly", Monthly), ("12", Monthly), ("m", Monthly),
        ("zero", AtMaturity), ("at_maturity", AtMaturity), ("MATURITY", AtMaturity),
    ] {
        assert_eq!(Frequency::parse(s), Some(f), "{s}");
    }
    assert_eq!(Frequency::parse("weekly"), None);
    assert_eq!(Frequency::parse(""), None);
}

#[test]
fn ten_year_semiannual_30_360() {
    let b = bond(d(2020, 1, 15), d(2030, 1, 15), 0.06, Frequency::SemiAnnual, DayCount::Thirty360US);
    let s = build(&b);
    assert_eq!(s.flows.len(), 20);
    for (i, c) in s.flows.iter().enumerate() {
        assert!((c.coupon - 30.0).abs() < 1e-12);
        assert_eq!(c.notional, 1000.0);
        if i < 19 {
            assert_eq!(c.principal, 0.0);
        } else {
            assert_eq!(c.principal, 1000.0);
        }
        assert_eq!(c.pay_date, c.period_end);
        assert_eq!(c.ref_start, c.period_start);
        assert_eq!(c.ref_end, c.period_end);
    }
    assert_eq!(s.flows[0].period_end, d(2020, 7, 15));
    assert_eq!(s.flows[19].period_end, d(2030, 1, 15));
    check_invariants(&b, &s);
}

#[test]
fn annual_actact_icma_and_isda() {
    let b = bond(d(2021, 3, 1), d(2026, 3, 1), 0.05, Frequency::Annual, DayCount::ActActICMA);
    let s = build(&b);
    assert_eq!(s.flows.len(), 5);
    for c in &s.flows {
        assert!((c.coupon - 50.0).abs() < 1e-12);
    }
    check_invariants(&b, &s);
    let b = bond(d(2021, 3, 1), d(2026, 3, 1), 0.05, Frequency::Annual, DayCount::ActActISDA);
    let s = build(&b);
    assert_eq!(s.flows.len(), 5);
    for c in &s.flows {
        assert!((c.coupon - 50.0).abs() < 0.2);
    }
}

#[test]
fn act365_uses_actual_days() {
    let b = bond(d(2024, 1, 1), d(2025, 1, 1), 0.04, Frequency::SemiAnnual, DayCount::Act365F);
    let s = build(&b);
    assert_eq!(s.flows.len(), 2);
    assert!((s.flows[0].coupon - 1000.0 * 0.04 * 182.0 / 365.0).abs() < 1e-9);
    assert!((s.flows[1].coupon - 1000.0 * 0.04 * 184.0 / 365.0).abs() < 1e-9);
}

#[test]
fn quarterly_and_monthly() {
    let b = bond(d(2022, 5, 10), d(2025, 5, 10), 0.08, Frequency::Quarterly, DayCount::Thirty360US);
    let s = build(&b);
    assert_eq!(s.flows.len(), 12);
    assert!(s.flows.iter().all(|c| (c.coupon - 20.0).abs() < 1e-12));
    check_invariants(&b, &s);

    let b = bond(d(2024, 1, 20), d(2025, 1, 20), 0.12, Frequency::Monthly, DayCount::Thirty360E);
    let s = build(&b);
    assert_eq!(s.flows.len(), 12);
    assert!(s.flows.iter().all(|c| (c.coupon - 10.0).abs() < 1e-12));
    check_invariants(&b, &s);
}

#[test]
fn end_of_month_rolls() {
    let b = bond(d(2029, 8, 31), d(2030, 8, 31), 0.06, Frequency::Monthly, DayCount::Thirty360US);
    let s = build(&b);
    assert_eq!(s.flows.len(), 12);
    let ends: Vec<_> = s.flows.iter().map(|c| c.period_end).collect();
    assert_eq!(ends[0], d(2029, 9, 30));
    assert_eq!(ends[1], d(2029, 10, 31));
    assert_eq!(ends[2], d(2029, 11, 30));
    assert_eq!(ends[5], d(2030, 2, 28));
    assert_eq!(ends[6], d(2030, 3, 31));
    assert_eq!(ends[11], d(2030, 8, 31));
    check_invariants(&b, &s);

    // Semi-annual with Feb-28 maturity: dates Aug-31 / Feb-28 pattern.
    let b = bond(d(2029, 2, 28), d(2030, 2, 28), 0.06, Frequency::SemiAnnual, DayCount::Thirty360US);
    let s = build(&b);
    assert_eq!(s.flows[0].period_end, d(2029, 8, 31));
    assert_eq!(s.flows[1].period_end, d(2030, 2, 28));
    assert!((s.flows[0].coupon - 30.0).abs() < 1e-12);

    // Non-EOM maturity on 30th stays on the 30th where possible (no drift).
    let b = bond(d(2029, 2, 28), d(2030, 8, 30), 0.06, Frequency::SemiAnnual, DayCount::Thirty360US);
    let s = build(&b);
    let ends: Vec<_> = s.flows.iter().map(|c| c.period_end).collect();
    assert_eq!(ends, vec![d(2029, 8, 30), d(2030, 2, 28), d(2030, 8, 30)]);
    assert!(ends.contains(&d(2029, 8, 30)));
    assert!(ends.contains(&d(2030, 2, 28)));
    assert_eq!(*ends.last().unwrap(), d(2030, 8, 30));
}

#[test]
fn front_short_stub() {
    let b = bond(d(2020, 3, 20), d(2022, 1, 15), 0.06, Frequency::SemiAnnual, DayCount::Thirty360US);
    let s = build(&b);
    let f = &s.flows;
    assert_eq!(f.len(), 4);
    assert_eq!(f[0].period_start, d(2020, 3, 20));
    assert_eq!(f[0].period_end, d(2020, 7, 15));
    // 30/360 US: Mar20 -> Jul15 = 115 days
    assert!((f[0].coupon - 1000.0 * 0.06 * 115.0 / 360.0).abs() < 1e-9);
    assert_eq!(f[0].ref_start, d(2020, 1, 15));
    assert_eq!(f[0].ref_end, d(2020, 7, 15));
    for c in &f[1..] {
        assert!((c.coupon - 30.0).abs() < 1e-12);
    }
    check_invariants(&b, &s);
}

#[test]
fn front_short_stub_icma() {
    let b = bond(d(2020, 3, 20), d(2022, 1, 15), 0.06, Frequency::SemiAnnual, DayCount::ActActICMA);
    let s = build(&b);
    let c = &s.flows[0];
    // 117 days of a 182-day reference period [Jan15, Jul15), semi-annual
    let expect = 1000.0 * 0.06 * (d(2020, 3, 20).days_until(d(2020, 7, 15)) as f64) / (182.0 * 2.0);
    assert!((c.coupon - expect).abs() < 1e-9, "{} vs {}", c.coupon, expect);
    assert_eq!(c.ref_start, d(2020, 1, 15));
    assert_eq!(c.ref_end, d(2020, 7, 15));
    check_invariants(&b, &s);
}

#[test]
fn first_coupon_long_stub() {
    let mut b = bond(d(2020, 3, 20), d(2022, 1, 15), 0.06, Frequency::SemiAnnual, DayCount::ActActICMA);
    b.first_coupon = Some(d(2021, 1, 15));
    let s = build(&b);
    let f = &s.flows;
    assert_eq!(f.len(), 3);
    assert_eq!(f[0].period_start, d(2020, 3, 20));
    assert_eq!(f[0].period_end, d(2021, 1, 15));
    // Long first period: stub fraction (Mar20->Jul15) + full period (Jul15->Jan15)
    let stub = d(2020, 3, 20).days_until(d(2020, 7, 15)) as f64 / (182.0 * 2.0);
    let expect = 1000.0 * 0.06 * (stub + 0.5);
    assert!((f[0].coupon - expect).abs() < 1e-9);
    assert!(f[0].coupon > 30.0);
    check_invariants(&b, &s);

    // 30/360 long stub: Mar20 2020 -> Jan15 2021 = 295 days
    b.day_count = DayCount::Thirty360US;
    let s = build(&b);
    assert!((s.flows[0].coupon - 1000.0 * 0.06 * 295.0 / 360.0).abs() < 1e-9);
}

#[test]
fn first_coupon_short_stub_override() {
    let mut b = bond(d(2020, 1, 1), d(2022, 1, 15), 0.06, Frequency::SemiAnnual, DayCount::Thirty360US);
    b.first_coupon = Some(d(2020, 1, 15));
    let s = build(&b);
    assert_eq!(s.flows.len(), 5);
    assert_eq!(s.flows[0].period_end, d(2020, 1, 15));
    assert!((s.flows[0].coupon - 1000.0 * 0.06 * 14.0 / 360.0).abs() < 1e-9);
    check_invariants(&b, &s);
}

#[test]
fn amortizing_bond() {
    let mut b = bond(d(2020, 1, 15), d(2023, 1, 15), 0.06, Frequency::SemiAnnual, DayCount::Thirty360US);
    b.amortization = vec![(d(2021, 1, 15), 0.25), (d(2022, 1, 15), 0.25)];
    let s = build(&b);
    let f = &s.flows;
    assert_eq!(f.len(), 6);
    let notionals: Vec<f64> = f.iter().map(|c| c.notional).collect();
    assert_eq!(notionals, vec![1000.0, 1000.0, 750.0, 750.0, 500.0, 500.0]);
    let principals: Vec<f64> = f.iter().map(|c| c.principal).collect();
    assert_eq!(principals, vec![0.0, 250.0, 0.0, 250.0, 0.0, 500.0]);
    assert!((f[2].coupon - 22.5).abs() < 1e-12);
    assert!((f[4].coupon - 15.0).abs() < 1e-12);
    check_invariants(&b, &s);
}

#[test]
fn amortization_not_on_schedule_date_rejected() {
    let mut b = bond(d(2020, 1, 15), d(2023, 1, 15), 0.06, Frequency::SemiAnnual, DayCount::Thirty360US);
    b.amortization = vec![(d(2021, 2, 1), 0.25)];
    let e = build_schedule(&b, &Calendar::weekends_only()).unwrap_err();
    assert!(matches!(e, Error::InvalidBond(_)));
}

#[test]
fn zero_coupon() {
    let b = bond(d(2024, 1, 10), d(2025, 1, 10), 0.0, Frequency::AtMaturity, DayCount::Act365F);
    let s = build(&b);
    assert_eq!(s.flows.len(), 1);
    let c = &s.flows[0];
    assert_eq!(c.coupon, 0.0);
    assert_eq!(c.principal, 1000.0);
    assert_eq!(c.period_start, d(2024, 1, 10));
    assert_eq!(c.period_end, d(2025, 1, 10));
    assert_eq!(c.notional, 1000.0);
    check_invariants(&b, &s);
}

#[test]
fn zero_rate_periodic_bond() {
    let b = bond(d(2024, 1, 10), d(2026, 1, 10), 0.0, Frequency::SemiAnnual, DayCount::Thirty360US);
    let s = build(&b);
    assert_eq!(s.flows.len(), 4);
    assert!(s.flows.iter().all(|c| c.coupon == 0.0));
    check_invariants(&b, &s);
}

#[test]
fn pay_date_adjustment_keeps_accrual_unadjusted() {
    // 2030-06-15 is a Saturday.
    let mut b = bond(d(2029, 6, 15), d(2030, 6, 15), 0.06, Frequency::Annual, DayCount::Thirty360US);
    b.bdc = BusinessDayConv::Following;
    let cal = Calendar::weekends_only();
    let s = build_schedule(&b, &cal).unwrap();
    assert_eq!(s.flows[0].period_end, d(2030, 6, 15));
    assert_eq!(s.flows[0].pay_date, d(2030, 6, 17));
    assert_eq!(s.flows[0].period_start, d(2029, 6, 15));
    assert!((s.flows[0].coupon - 60.0).abs() < 1e-12);

    // Add a holiday on the Monday: pay moves to Tuesday.
    let cal = Calendar::with_holidays(vec![d(2030, 6, 17)]);
    let s = build_schedule(&b, &cal).unwrap();
    assert_eq!(s.flows[0].pay_date, d(2030, 6, 18));

    // Preceding goes back to Friday.
    b.bdc = BusinessDayConv::Preceding;
    let s = build_schedule(&b, &Calendar::weekends_only()).unwrap();
    assert_eq!(s.flows[0].pay_date, d(2030, 6, 14));

    // Pay dates of multi-period bond are business days and sorted.
    b.issue_date = d(2020, 6, 15);
    b.freq = Frequency::Quarterly;
    b.bdc = BusinessDayConv::ModifiedFollowing;
    let s = build_schedule(&b, &Calendar::weekends_only()).unwrap();
    for c in &s.flows {
        assert!(Calendar::weekends_only().is_business_day(c.pay_date));
        assert!(c.pay_date >= c.period_end || c.pay_date.days_until(c.period_end) <= 3);
    }
    check_invariants(&b, &s);
}

#[test]
fn invalid_bonds_rejected() {
    let ok = bond(d(2020, 1, 15), d(2025, 1, 15), 0.05, Frequency::SemiAnnual, DayCount::Thirty360US);
    assert!(ok.validate().is_ok());
    let cal = Calendar::weekends_only();
    let cases: Vec<Box<dyn Fn(&mut Bond)>> = vec![
        Box::new(|b| b.face = 0.0),
        Box::new(|b| b.face = -5.0),
        Box::new(|b| b.face = f64::NAN),
        Box::new(|b| b.face = f64::INFINITY),
        Box::new(|b| b.coupon_rate = -0.01),
        Box::new(|b| b.coupon_rate = f64::NAN),
        Box::new(|b| b.maturity = b.issue_date),
        Box::new(|b| b.maturity = d(2019, 1, 1)),
        Box::new(|b| { b.freq = Frequency::AtMaturity; b.coupon_rate = 0.05; }),
        Box::new(|b| b.first_coupon = Some(d(2020, 1, 15))),
        Box::new(|b| b.first_coupon = Some(d(2025, 1, 15))),
        Box::new(|b| b.first_coupon = Some(d(2019, 12, 1))),
        Box::new(|b| b.amortization = vec![(d(2020, 1, 15), 0.1)]),
        Box::new(|b| b.amortization = vec![(d(2025, 1, 15), 0.1)]),
        Box::new(|b| b.amortization = vec![(d(2021, 1, 15), 0.0)]),
        Box::new(|b| b.amortization = vec![(d(2021, 1, 15), 1.0)]),
        Box::new(|b| b.amortization = vec![(d(2021, 1, 15), 0.6), (d(2022, 1, 15), 0.4)]),
        Box::new(|b| b.amortization = vec![(d(2022, 1, 15), 0.2), (d(2021, 1, 15), 0.2)]),
        Box::new(|b| b.amortization = vec![(d(2021, 1, 15), 0.2), (d(2021, 1, 15), 0.2)]),
    ];
    for (i, f) in cases.iter().enumerate() {
        let mut b = ok.clone();
        f(&mut b);
        assert!(matches!(b.validate(), Err(Error::InvalidBond(_))), "case {i}");
        assert!(matches!(build_schedule(&b, &cal), Err(Error::InvalidBond(_))), "case {i}");
    }
}

#[test]
fn invariants_across_many_bonds() {
    let freqs = [Frequency::Annual, Frequency::SemiAnnual, Frequency::Quarterly, Frequency::Monthly];
    let dcs = [
        DayCount::Thirty360US, DayCount::Thirty360E, DayCount::Act360,
        DayCount::Act365F, DayCount::ActActISDA, DayCount::ActActICMA,
    ];
    let bdcs = [
        BusinessDayConv::Unadjusted, BusinessDayConv::Following,
        BusinessDayConv::ModifiedFollowing, BusinessDayConv::Preceding,
    ];
    let cal = Calendar::with_holidays(vec![d(2027, 1, 1), d(2028, 12, 25)]);
    let mats = [d(2030, 2, 28), d(2030, 8, 31), d(2031, 1, 30), d(2029, 2, 28), d(2032, 2, 29), d(2030, 6, 15)];
    let issues = [d(2024, 1, 31), d(2024, 2, 29), d(2024, 7, 1), d(2025, 11, 30), d(2026, 3, 3)];
    let mut n = 0;
    for &m in &mats {
        for &i in &issues {
            for &f in &freqs {
                for &dc in &dcs {
                    let mut b = bond(i, m, 0.0725, f, dc);
                    b.bdc = bdcs[n % 4];
                    n += 1;
                    let s = build_schedule(&b, &cal).unwrap();
                    check_invariants(&b, &s);
                    let per = 12 / f.per_year() as i32;
                    for c in &s.flows {
                        assert!(c.coupon > 0.0 && c.coupon.is_finite());
                        assert!(cal.is_business_day(c.pay_date) || b.bdc == BusinessDayConv::Unadjusted);
                    }
                    // all but possibly first are regular: period lengths about `per` months
                    for c in s.flows.iter().skip(1) {
                        let days = c.period_start.days_until(c.period_end);
                        assert!(days >= 28 * per - 3 && days <= 31 * per + 1, "{days} {:?}", c);
                    }
                }
            }
        }
    }
}

#[test]
fn amortization_with_stub_and_icma_sums() {
    let mut b = bond(d(2020, 3, 20), d(2023, 1, 15), 0.05, Frequency::SemiAnnual, DayCount::ActActICMA);
    b.amortization = vec![(d(2021, 1, 15), 0.3), (d(2022, 7, 15), 0.3)];
    let s = build(&b);
    check_invariants(&b, &s);
    assert!((s.flows.last().unwrap().principal - 400.0).abs() < 1e-9);
}

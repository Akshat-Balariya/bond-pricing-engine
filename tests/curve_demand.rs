use bond_engine::batch::{price_one_owned_with, PricingRequest, QuoteInput};
use bond_engine::calendar::{BusinessDayConv, Calendar};
use bond_engine::curve::{dirty_from_zspread, zspread_from_dirty, Curve};
use bond_engine::date::Date;
use bond_engine::daycount::DayCount;
use bond_engine::demand::{analyze, calibrate_isoelastic, DemandModel};
use bond_engine::schedule::{build_schedule, Bond, Frequency};

fn d(y: i32, m: u32, dd: u32) -> Date {
    Date::from_ymd(y, m, dd).unwrap()
}

fn bond() -> Bond {
    Bond {
        id: "T".into(),
        face: 100.0,
        coupon_rate: 0.07,
        issue_date: d(2024, 3, 15),
        maturity: d(2034, 3, 15),
        freq: Frequency::SemiAnnual,
        day_count: DayCount::Thirty360US,
        bdc: BusinessDayConv::Unadjusted,
        first_coupon: None,
        amortization: vec![],
    }
}

fn req(input: QuoteInput) -> PricingRequest {
    PricingRequest { bond: bond(), settle: d(2026, 12, 9), input }
}

fn curve() -> Curve {
    Curve::new(&[(0.25, 0.06), (1.0, 0.065), (5.0, 0.07), (10.0, 0.073), (30.0, 0.075)]).unwrap()
}

#[test]
fn curve_interpolation_and_extrapolation() {
    let flat = Curve::new(&[(1.0, 0.05), (10.0, 0.05)]).unwrap();
    for t in [0.1, 1.0, 3.7, 10.0, 25.0] {
        assert!((flat.discount_factor(t) - (-0.05 * t).exp()).abs() < 1e-15, "t={t}");
    }
    assert_eq!(flat.discount_factor(0.0), 1.0);
    let c = curve();
    // Exact at the nodes, monotone decreasing discount factors in between, flat zero rate beyond.
    assert!((c.zero_rate(5.0) - 0.07).abs() < 1e-14);
    let mut prev = 1.0;
    for i in 1..400 {
        let df = c.discount_factor(i as f64 * 0.1);
        assert!(df < prev);
        prev = df;
    }
    assert!((c.zero_rate(60.0) - 0.075).abs() < 1e-14);
}

#[test]
fn curve_rejects_bad_input() {
    assert!(Curve::new(&[]).is_err());
    assert!(Curve::new(&[(2.0, 0.05), (1.0, 0.05)]).is_err());
    assert!(Curve::new(&[(1.0, 0.05), (1.0, 0.06)]).is_err());
    assert!(Curve::new(&[(0.0, 0.05)]).is_err());
    assert!(Curve::new(&[(1.0, f64::NAN)]).is_err());
    assert!(Curve::parse_csv("tenor_years,zero_rate\n1,0.05\n2,0.055\n".as_bytes()).is_ok());
    assert!(Curve::parse_csv("tenor,rate\n1,0.05\n".as_bytes()).is_err());
}

#[test]
fn zspread_roundtrip_and_monotonicity() {
    let b = bond();
    let s = build_schedule(&b, &Calendar::weekends_only()).unwrap();
    let c = curve();
    let settle = d(2026, 12, 9);
    let mut prev = f64::INFINITY;
    for z in [-0.02, -0.005, 0.0, 0.003, 0.02, 0.2] {
        let p = dirty_from_zspread(&b, &s.flows, settle, &c, z);
        assert!(p < prev, "price must fall as the spread rises");
        prev = p;
        let back = zspread_from_dirty(&b, &s.flows, settle, &c, p).unwrap();
        assert!((back - z).abs() < 1e-11, "z={z} back={back}");
    }
    // On a flat curve a zero-spread price equals the continuous-rate discounting of the flows.
    let flat = Curve::new(&[(1.0, 0.04)]).unwrap();
    let p = dirty_from_zspread(&b, &s.flows, settle, &flat, 0.0);
    let manual: f64 = s.flows.iter().filter(|f| f.pay_date > settle).map(|f| (f.coupon + f.principal) * (-0.04 * f64::from(settle.days_until(f.pay_date)) / 365.0).exp()).sum();
    assert!((p - manual).abs() < 1e-12);
}

#[test]
fn zspread_quote_in_batch_needs_curve_and_matches_curve_price() {
    let cal = Calendar::weekends_only();
    let no_curve = price_one_owned_with(req(QuoteInput::ZSpread(0.003)), &cal, None);
    assert!(no_curve.error.is_some());
    let c = curve();
    let r = price_one_owned_with(req(QuoteInput::ZSpread(0.003)), &cal, Some(&c));
    assert!(r.error.is_none(), "{:?}", r.error);
    let b = bond();
    let s = build_schedule(&b, &cal).unwrap();
    let dirty = dirty_from_zspread(&b, &s.flows, d(2026, 12, 9), &c, 0.003);
    assert!((r.dirty - dirty).abs() < 1e-9, "{} vs {}", r.dirty, dirty);
    // Re-quoting that clean price as a plain price gives the same yield.
    let r2 = price_one_owned_with(req(QuoteInput::CleanPrice(r.clean)), &cal, None);
    assert!((r.ytm - r2.ytm).abs() < 1e-12);
}

#[test]
fn isoelastic_elasticity_is_exact_and_matches_finite_differences() {
    let cal = Calendar::weekends_only();
    for eps in [-0.5, -3.0, -12.0] {
        let m = DemandModel::Isoelastic { base_demand: 1.0e6, elasticity: eps };
        let a = analyze(&req(QuoteInput::Yield(0.0725)), &cal, &m, &[-25.0, -10.0, 10.0, 25.0], 0.25, None).unwrap();
        assert!((a.price_elasticity - eps).abs() < 1e-12);
        assert!((a.demand - 1.0e6).abs() < 1e-6);
        assert!(a.fd_abs_error < 1e-5 * eps.abs(), "fd error {}", a.fd_abs_error);
        // Law of demand: higher yield = lower price = more demand; dQ/dP < 0.
        assert!(a.dq_dp < 0.0);
        assert!(a.yield_semi_elasticity_per_bp > 0.0);
        for s in &a.shocks {
            assert_eq!(s.demand_change > 0.0, s.bp > 0.0);
            assert!((s.arc_elasticity - eps).abs() < 0.02 * eps.abs(), "arc {} vs {eps}", s.arc_elasticity);
        }
    }
}

#[test]
fn logistic_analytic_matches_finite_differences_and_semi_elasticity() {
    let cal = Calendar::weekends_only();
    let m = DemandModel::Logistic { max_demand: 5.0e6, midpoint_yield: 0.07, steepness_per_100bp: 1.5 };
    let a = analyze(&req(QuoteInput::Yield(0.0725)), &cal, &m, &[10.0], 0.25, None).unwrap();
    assert!(a.price_elasticity < 0.0);
    assert!((a.fd_price_elasticity - a.price_elasticity).abs() / a.price_elasticity.abs() < 1e-4);
    // s = (1/Q) dQ/dy_bp: check against a direct 0.01 bp difference in yield space.
    let a_hi = analyze(&req(QuoteInput::Yield(0.0725 + 1e-6)), &cal, &m, &[], 0.25, None).unwrap();
    let a_lo = analyze(&req(QuoteInput::Yield(0.0725 - 1e-6)), &cal, &m, &[], 0.25, None).unwrap();
    let s_fd = (a_hi.demand - a_lo.demand) / 0.02 / a.demand;
    assert!((s_fd - a.yield_semi_elasticity_per_bp).abs() < 1e-6 * s_fd.abs().max(1e-6) + 1e-9, "{s_fd} vs {}", a.yield_semi_elasticity_per_bp);
}

#[test]
fn clearing_level_clears_the_offering_and_is_monotone() {
    let cal = Calendar::weekends_only();
    let m = DemandModel::Isoelastic { base_demand: 1.0e6, elasticity: -3.0 };
    let mut prev_y = f64::NEG_INFINITY;
    for size in [0.5e6, 1.0e6, 1.5e6, 3.0e6] {
        let a = analyze(&req(QuoteInput::Yield(0.0725)), &cal, &m, &[], 0.25, Some(size)).unwrap();
        let c = a.clearing.expect("clearing exists");
        assert!((c.demand - size).abs() < 1e-6 * size, "demand {} vs {size}", c.demand);
        assert!(c.yield_ > prev_y, "a larger offering must clear at a higher yield");
        prev_y = c.yield_;
        assert!((c.proceeds - size * c.clean / 100.0).abs() / c.proceeds < 0.05); // dirty ~ clean + accrued
    }
    // Offering equal to base demand clears at the quoted yield.
    let a = analyze(&req(QuoteInput::Yield(0.0725)), &cal, &m, &[], 0.25, Some(1.0e6)).unwrap();
    assert!((a.clearing.unwrap().yield_ - 0.0725).abs() < 1e-9);
    // A logistic book can never clear more than its ceiling.
    let lg = DemandModel::Logistic { max_demand: 1.0e6, midpoint_yield: 0.07, steepness_per_100bp: 1.0 };
    assert!(analyze(&req(QuoteInput::Yield(0.07)), &cal, &lg, &[], 0.25, Some(2.0e6)).unwrap().clearing.is_none());
}

#[test]
fn calibration_recovers_exact_elasticity_and_rejects_bad_bids() {
    let bids: Vec<(f64, f64)> = [97.0, 98.5, 100.0, 101.0, 103.0].iter().map(|&p| (p, 2.0e6 * (p / 100.0f64).powf(-4.2))).collect();
    let f = calibrate_isoelastic(&bids).unwrap();
    assert!((f.elasticity + 4.2).abs() < 1e-10);
    assert!((f.r_squared - 1.0).abs() < 1e-12);
    assert!((f.demand_at(100.0) - 2.0e6).abs() < 1e-3);
    assert!(calibrate_isoelastic(&[(100.0, 5.0)]).is_err());
    assert!(calibrate_isoelastic(&[(100.0, 5.0), (100.0, 6.0)]).is_err());
    assert!(calibrate_isoelastic(&[(100.0, 5.0), (-1.0, 6.0)]).is_err());
    assert!(calibrate_isoelastic(&[(100.0, 0.0), (99.0, 6.0)]).is_err());
}

#[test]
fn invalid_models_and_quotes_are_rejected() {
    let cal = Calendar::weekends_only();
    for m in [
        DemandModel::Isoelastic { base_demand: 1.0e6, elasticity: 2.0 },
        DemandModel::Isoelastic { base_demand: 0.0, elasticity: -2.0 },
        DemandModel::Isoelastic { base_demand: 1.0e6, elasticity: f64::NAN },
        DemandModel::Logistic { max_demand: 1.0, midpoint_yield: 0.07, steepness_per_100bp: -1.0 },
    ] {
        assert!(analyze(&req(QuoteInput::Yield(0.07)), &cal, &m, &[], 0.25, None).is_err(), "{m:?}");
    }
    let m = DemandModel::Isoelastic { base_demand: 1.0e6, elasticity: -3.0 };
    assert!(analyze(&req(QuoteInput::ZSpread(0.01)), &cal, &m, &[], 0.25, None).is_err());
    assert!(analyze(&req(QuoteInput::Yield(0.07)), &cal, &m, &[], 0.0, None).is_err());
    assert!(analyze(&req(QuoteInput::Yield(0.07)), &cal, &m, &[], 0.25, Some(-5.0)).is_err());
}

#[test]
fn analysis_is_deterministic() {
    let cal = Calendar::weekends_only();
    let m = DemandModel::Isoelastic { base_demand: 1.0e6, elasticity: -3.0 };
    let a = analyze(&req(QuoteInput::CleanPrice(99.5)), &cal, &m, &[10.0], 0.25, Some(1.2e6)).unwrap();
    let b = analyze(&req(QuoteInput::CleanPrice(99.5)), &cal, &m, &[10.0], 0.25, Some(1.2e6)).unwrap();
    assert_eq!(a.price_elasticity.to_bits(), b.price_elasticity.to_bits());
    assert_eq!(a.clearing.unwrap().yield_.to_bits(), b.clearing.unwrap().yield_.to_bits());
}

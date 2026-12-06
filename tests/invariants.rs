//! Property-based invariant proofs (proptest, deterministic: fixed ChaCha seed, 2000 cases each)
//! plus an independent, deliberately naive reference pricer used as an oracle.

use bond_engine::batch::{price_batch, price_batch_owned, price_one, PricingRequest, PricingResult, QuoteInput};
use bond_engine::calendar::{BusinessDayConv, Calendar};
use bond_engine::date::{days_in_month, Date};
use bond_engine::daycount::{day_count, year_fraction, year_fraction_icma, DayCount};
use bond_engine::pricing::*;
use bond_engine::schedule::{build_schedule, Bond, Frequency, Schedule};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

// ---------------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------------

const CASES: u32 = 2000;

fn check<S: Strategy>(seed: u8, s: S, f: impl Fn(S::Value) -> Result<(), TestCaseError>)
where
    S::Value: std::fmt::Debug,
{
    let cfg = Config { cases: CASES, failure_persistence: None, max_shrink_iters: 2000, ..Config::default() };
    let mut runner = TestRunner::new_with_rng(cfg, TestRng::from_seed(RngAlgorithm::ChaCha, &[seed; 32]));
    if let Err(e) = runner.run(&s, f) {
        panic!("property failed: {e}");
    }
}

fn d(y: i32, m: u32, dd: u32) -> Date {
    Date::from_ymd(y, m, dd).unwrap()
}

const FREQS: [Frequency; 5] =
    [Frequency::AtMaturity, Frequency::Annual, Frequency::SemiAnnual, Frequency::Quarterly, Frequency::Monthly];
const DCS: [DayCount; 6] = [
    DayCount::Thirty360US,
    DayCount::Thirty360E,
    DayCount::Act360,
    DayCount::Act365F,
    DayCount::ActActISDA,
    DayCount::ActActICMA,
];
const BDCS: [BusinessDayConv; 4] = [
    BusinessDayConv::Unadjusted,
    BusinessDayConv::Following,
    BusinessDayConv::ModifiedFollowing,
    BusinessDayConv::Preceding,
];
const FACES: [f64; 6] = [1.0, 100.0, 1000.0, 1e6, 12345.67, 0.01];

#[derive(Clone, Debug)]
struct Params {
    iy: i32,
    im: u32,
    id: u32,
    term: i32,
    fi: usize,
    di: usize,
    bi: usize,
    coupon: f64,
    face: usize,
    settle_u: f64,
    fc_u: Option<f64>,
    amort_seed: u64,
    y: f64,
}

fn params() -> impl Strategy<Value = Params> {
    let a = (1990i32..2050, 1u32..=12, 1u32..=31, prop_oneof![1i32..=60, 1i32..=800, 1i32..=18300, 3000i32..=11000]);
    let b = (0usize..5, 0usize..6, 0usize..4);
    let c = (
        prop_oneof![Just(0.0), 0.0..0.25f64, 0.0..0.002f64, 0.25..0.6f64],
        0usize..FACES.len(),
        0.0..1.0f64,
        prop::option::weighted(0.25, 0.0..1.0f64),
        any::<u64>(),
        prop_oneof![-0.03..0.35f64, -0.005..0.02f64],
    );
    (a, b, c).prop_map(|((iy, im, id, term), (fi, di, bi), (coupon, face, settle_u, fc_u, amort_seed, y))| {
        Params { iy, im, id, term, fi, di, bi, coupon, face, settle_u, fc_u, amort_seed, y }
    })
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 11) as f64) / ((1u64 << 53) as f64)
    }
}

struct Case {
    bond: Bond,
    sched: Schedule,
    settle: Date,
    y: f64,
}

fn make(p: &Params) -> Result<Case, TestCaseError> {
    let issue = d(p.iy, p.im, p.id.min(days_in_month(p.iy, p.im)));
    let maturity = issue.add_days(p.term);
    let freq = FREQS[p.fi];
    let zero = freq == Frequency::AtMaturity;
    let fc = match p.fc_u {
        Some(u) if !zero && p.term >= 2 => {
            let off = 1 + ((u * (p.term - 1) as f64) as i32).min(p.term - 2);
            Some(issue.add_days(off))
        }
        _ => None,
    };
    let mut bond = Bond {
        id: "P".into(),
        face: FACES[p.face],
        coupon_rate: if zero { 0.0 } else { p.coupon },
        issue_date: issue,
        maturity,
        freq,
        day_count: DCS[p.di],
        bdc: BDCS[p.bi],
        first_coupon: fc,
        amortization: vec![],
    };
    let cal = Calendar::weekends_only();
    let mut sched = build_schedule(&bond, &cal).map_err(|e| TestCaseError::fail(format!("build failed: {e}")))?;
    if !zero && p.amort_seed % 4 == 0 && sched.flows.len() >= 2 {
        let mut rng = Lcg(p.amort_seed ^ 0x9E37_79B9);
        let ends: Vec<Date> = sched.flows[..sched.flows.len() - 1].iter().map(|c| c.period_end).collect();
        let picked: Vec<Date> = ends.into_iter().filter(|_| rng.next() < 0.4).collect();
        if !picked.is_empty() {
            let n = picked.len() as f64;
            bond.amortization = picked.into_iter().map(|dt| (dt, 0.8 / n * (0.1 + 0.9 * rng.next()))).collect();
            sched = build_schedule(&bond, &cal).map_err(|e| TestCaseError::fail(format!("amort build failed: {e}")))?;
        }
    }
    let settle = issue.add_days(((p.settle_u * p.term as f64) as i32).min(p.term - 1));
    if settle >= sched.flows.last().unwrap().pay_date {
        // Final payment date adjusted (Preceding) to on/before settle: nothing left to price.
        return Err(TestCaseError::reject("settle on/after final payment date"));
    }
    // Payment-lag windows (pending or early-paid coupons) are priced too: see pricing.rs CONTRACT.
    Ok(Case { bond, sched, settle, y: p.y })
}

fn rel_close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol * a.abs().max(b.abs()).max(1.0)
}

// ---------------------------------------------------------------------------------------------
// Independent slow reference pricer: explicit loop, powf, plain day-count helpers.
// ---------------------------------------------------------------------------------------------

fn ref_dirty(b: &Bond, s: &Schedule, settle: Date, y: f64) -> Option<f64> {
    let fut: Vec<_> = s.flows.iter().filter(|c| c.pay_date > settle).collect();
    let scale = 100.0 / b.face;
    if b.freq == Frequency::AtMaturity {
        let dc = if b.day_count == DayCount::ActActICMA { DayCount::ActActISDA } else { b.day_count };
        return Some(fut.iter().map(|c| (c.coupon + c.principal) * (1.0 + y).powf(-year_fraction(dc, settle, c.pay_date))).sum::<f64>() * scale);
    }
    let f = b.freq.per_year() as f64;
    let fl = &s.flows;
    // Absolute period-time axis: T(period_end_i) = sum of period lengths up to i.
    let mut t_end = Vec::with_capacity(fl.len());
    let mut acc = 0.0;
    for i in 0..fl.len() {
        acc += ref_periods(b, s, i, fl[i].period_start, fl[i].period_end)?;
        t_end.push(acc);
    }
    // Period containing settle (or none if settle >= maturity).
    let p = fl.iter().position(|c| c.period_end > settle);
    let t_settle = match p {
        Some(p) => t_end[p] - ref_periods(b, s, p, settle, fl[p].period_end)?,
        None => f64::INFINITY,
    };
    let mut tot = 0.0;
    for c in fl.iter().filter(|c| c.pay_date > settle) {
        let i = fl.iter().position(|x| x.period_end == c.period_end).unwrap();
        // pending coupons (period ended, still unpaid) are due now: exponent 0
        let e = if c.period_end <= settle { 0.0 } else { t_end[i] - t_settle };
        tot += (c.coupon + c.principal) * (1.0 + y / f).powf(-e);
    }
    Some(tot * scale)
}

/// Naive quasi-period measure of [a, b] inside period i (in regular periods). Quasi dates for a
/// long first period are rebuilt by stepping back from the period end; returns None when that
/// reconstruction does not reproduce the engine's `ref_start` (oracle not applicable).
fn ref_periods(b: &Bond, s: &Schedule, i: usize, a: Date, e: Date) -> Option<f64> {
    let c = &s.flows[i];
    let fpy = b.freq.per_year();
    let frac = |qs: Date, qe: Date, x0: Date, x1: Date| -> f64 {
        let x0 = x0.max(qs);
        let x1 = x1.min(qe);
        if x1 <= x0 {
            return 0.0;
        }
        match b.day_count {
            DayCount::Thirty360US | DayCount::Thirty360E => {
                let big_e = 360.0 / fpy as f64;
                let pos = |x: Date| if x >= qe { big_e } else { (day_count(b.day_count, qs, x) as f64).max(0.0).min(big_e) };
                (pos(x1) - pos(x0)) / big_e
            }
            _ => x0.days_until(x1) as f64 / qs.days_until(qe) as f64,
        }
    };
    let mut quasi = vec![(c.ref_start, c.ref_end)];
    if c.ref_end != c.period_end {
        let step = 12 / fpy as i32;
        let back = |j: i32| {
            let d = c.period_end.add_months(-j * step);
            if c.period_end.is_end_of_month() {
                let (yy, mm, _) = d.ymd();
                Date::from_ymd(yy, mm, days_in_month(yy, mm)).unwrap()
            } else {
                d
            }
        };
        quasi.clear();
        let mut j = 0;
        loop {
            quasi.push((back(j + 1), back(j)));
            if back(j + 1) <= c.period_start {
                break;
            }
            j += 1;
        }
        if quasi.last().unwrap().0 != c.ref_start {
            return None;
        }
    }
    // dates before the first quasi period (pre-issue settles) are outside the oracle's scope
    if a < quasi.last().unwrap().0 {
        return None;
    }
    Some(quasi.iter().map(|&(qs, qe)| frac(qs, qe, a, e)).sum::<f64>())
}

fn ref_accrued(b: &Bond, s: &Schedule, settle: Date) -> Option<f64> {
    if b.freq == Frequency::AtMaturity {
        return Some(0.0);
    }
    let fl = &s.flows;
    let accrual = |i: usize| -> Option<f64> {
        let c = &fl[i];
        if settle <= c.period_start {
            return Some(0.0);
        }
        let e = settle.min(c.period_end);
        let yf = match b.day_count {
            DayCount::ActActICMA if c.ref_end == c.period_end => {
                year_fraction_icma(c.period_start, e, c.ref_start, c.ref_end, b.freq.per_year())
            }
            DayCount::ActActICMA => ref_periods(b, s, i, c.period_start, e)? / b.freq.per_year() as f64,
            dc => year_fraction(dc, c.period_start, e),
        };
        Some(b.coupon_rate * c.notional * yf)
    };
    let mut acc = 0.0;
    for (i, c) in fl.iter().enumerate() {
        let paid = c.pay_date <= settle;
        let ended = c.period_end <= settle;
        let started = c.period_start < settle;
        if !paid && ended {
            acc += c.coupon; // pending, owed to buyer
        } else if !paid && started {
            acc += accrual(i)?; // current period
        } else if paid && !ended {
            acc -= c.coupon - accrual(i)?; // paid early: unearned part back to the buyer
        }
    }
    Some(acc * 100.0 / b.face)
}

// ---------------------------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------------------------

#[test]
fn prop_price_monotone_decreasing_and_convex() {
    check(1, params(), |p| {
        let c = make(&p)?;
        let (b, s) = (&c.bond, &c.sched);
        let h = 1e-4;
        let f = |y: f64| clean_price_from_yield(b, s, c.settle, y);
        let (lo, mid, hi) = (f(c.y - h), f(c.y), f(c.y + h));
        prop_assert!(lo >= mid && mid >= hi, "not monotone: {lo} {mid} {hi}");
        if b.freq != Frequency::AtMaturity {
            prop_assert!(lo > hi, "not strictly decreasing: {lo} {hi}");
        }
        // all coupons and principals are non-negative => convex in yield
        let sd = lo - 2.0 * mid + hi;
        prop_assert!(sd >= -1e-11 * mid.abs().max(1.0), "second difference {sd} negative");
        // wide-range monotonicity
        let ys = [-0.03, 0.0, 0.01, 0.05, 0.1, 0.3, 0.8, 2.0];
        let mut prev = f64::INFINITY;
        for &y in &ys {
            let p = dirty_price_from_yield(b, s, c.settle, y);
            prop_assert!(p <= prev + 1e-12 * prev.abs().min(1e12), "dirty not decreasing at y={y}");
            prev = p;
        }
        Ok(())
    });
}

#[test]
fn prop_yield_price_roundtrip() {
    check(2, params(), |p| {
        let c = make(&p)?;
        let (b, s) = (&c.bond, &c.sched);
        let px = clean_price_from_yield(b, s, c.settle, c.y);
        // Skip degenerate prices whose yield-sensitivity is below f64 resolution.
        let dirty = dirty_price_from_yield(b, s, c.settle, c.y);
        let sens = risk(b, s, c.settle, c.y).dv01 * 1e4; // |dP/dy|
        prop_assume!(sens > 1e-6 * dirty.abs().max(1e-300) && dirty > 1e-9);
        let y2 = yield_from_clean_price(b, s, c.settle, px)
            .map_err(|e| TestCaseError::fail(format!("solve failed for px={px}: {e}")))?;
        prop_assert!((y2 - c.y).abs() <= 1e-9, "y {} -> px {} -> y {} (err {:e})", c.y, px, y2, (y2 - c.y).abs());
        Ok(())
    });
}

#[test]
fn prop_clean_plus_accrued_is_dirty_and_accrued_bounded() {
    check(3, params(), |p| {
        let c = make(&p)?;
        let (b, s) = (&c.bond, &c.sched);
        let clean = clean_price_from_yield(b, s, c.settle, c.y);
        let dirty = dirty_price_from_yield(b, s, c.settle, c.y);
        let acc = accrued_interest(b, s, c.settle);
        prop_assert!(rel_close(clean + acc, dirty, 1e-12), "{clean}+{acc} != {dirty}");
        prop_assert!(acc.is_finite());
        if b.freq == Frequency::AtMaturity {
            prop_assert!(acc == 0.0);
        } else {
            // Upper bound: coupons of unpaid periods that have started (pending + current).
            // Lower bound: minus coupons already paid for periods that have not ended (early pay).
            let k = 100.0 / b.face;
            let hi: f64 = s.flows.iter().filter(|f| f.pay_date > c.settle && f.period_start < c.settle).map(|f| f.coupon * k).sum();
            let lo: f64 = s.flows.iter().filter(|f| f.pay_date <= c.settle && f.period_end > c.settle).map(|f| f.coupon * k).sum();
            prop_assert!(acc <= hi * (1.0 + 1e-9) + 1e-12, "accrued {acc} exceeds unpaid started coupons {hi}");
            prop_assert!(acc >= -lo * (1.0 + 1e-9) - 1e-12, "accrued {acc} below -early-paid coupons {lo}");
            if lo == 0.0 {
                prop_assert!(acc >= 0.0, "negative accrued {acc} without an early-paid coupon");
            }
        }
        Ok(())
    });
}

#[test]
fn prop_matches_independent_reference() {
    check(4, params(), |p| {
        let c = make(&p)?;
        let (b, s) = (&c.bond, &c.sched);
        let want = ref_dirty(b, s, c.settle, c.y);
        let wa = ref_accrued(b, s, c.settle);
        let (want, wa) = match (want, wa) {
            (Some(w), Some(a)) => (w, a),
            _ => return Err(TestCaseError::reject("outside oracle scope")),
        };
        let got = dirty_price_from_yield(b, s, c.settle, c.y);
        prop_assert!(rel_close(got, want, 1e-9), "dirty {got} vs ref {want}");
        let ga = accrued_interest(b, s, c.settle);
        prop_assert!(rel_close(ga, wa, 1e-9), "accrued {ga} vs ref {wa}");
        Ok(())
    });
}

#[test]
fn prop_accrued_zero_at_period_start() {
    check(5, params(), |p| {
        let mut c = make(&p)?;
        prop_assume!(c.bond.freq != Frequency::AtMaturity);
        // Settle on the start of some period whose predecessor has already paid.
        let n = c.sched.flows.len();
        let i = (p.amort_seed as usize) % n;
        let start = c.sched.flows[i].period_start;
        prop_assume!(i == 0 || c.sched.flows[i - 1].pay_date <= start);
        c.settle = start;
        prop_assert!(accrued_interest(&c.bond, &c.sched, start) == 0.0);
        Ok(())
    });
}

#[test]
fn prop_accrued_monotone_within_period() {
    check(6, params(), |p| {
        let c = make(&p)?;
        let (b, s) = (&c.bond, &c.sched);
        prop_assume!(b.freq != Frequency::AtMaturity);
        let cur = s.flows.iter().find(|f| f.pay_date > c.settle).unwrap();
        let next = c.settle.add_days(1);
        prop_assume!(next < cur.period_end && next < cur.pay_date);
        let a0 = accrued_interest(b, s, c.settle);
        let a1 = accrued_interest(b, s, next);
        prop_assert!(a1 >= a0 - 1e-12, "accrued decreased {a0} -> {a1}");
        Ok(())
    });
}

/// A regular, stub-free bond whose settle is a coupon date, priced at yield == coupon => 100.
#[test]
fn prop_par_on_coupon_date() {
    let st = (
        1990i32..2040,
        1u32..=12,
        1u32..=27,
        1usize..5,
        1i32..=40,
        0usize..2,
        0usize..4,
        0.0..0.3f64,
        any::<u32>(),
    );
    check(7, st, |(y, m, dd, fi, years, dci, bi, coupon, k)| {
        let freq = FREQS[fi + 0];
        prop_assume!(freq != Frequency::AtMaturity);
        let fpy = freq.per_year() as i32;
        let issue = d(y, m, dd);
        let nper = years * fpy;
        let mat = issue.add_months(nper * 12 / fpy);
        let dc = [DayCount::Thirty360US, DayCount::ActActICMA][dci];
        let b = Bond {
            id: "par".into(),
            face: 100.0,
            coupon_rate: coupon,
            issue_date: issue,
            maturity: mat,
            freq,
            day_count: dc,
            bdc: BDCS[bi],
            first_coupon: None,
            amortization: vec![],
        };
        let s = build_schedule(&b, &Calendar::weekends_only()).unwrap();
        prop_assert_eq!(s.flows.len() as i32, nper);
        let idx = (k % nper as u32) as i32; // settle = issue + idx periods
        let settle = issue.add_months(idx * 12 / fpy);
        let clean = clean_price_from_yield(&b, &s, settle, coupon);
        prop_assert!((clean - 100.0).abs() < 1e-9, "clean {clean} at par ({dc:?}, {freq:?}, settle {settle})");
        if b.bdc == BusinessDayConv::Unadjusted {
            prop_assert!(accrued_interest(&b, &s, settle) == 0.0);
        }
        // and one coupon period earlier/later in dirty terms: dirty == clean + accrued
        let dirty = dirty_price_from_yield(&b, &s, settle, coupon);
        prop_assert!(rel_close(dirty, clean + accrued_interest(&b, &s, settle), 1e-12));
        Ok(())
    });
}

#[test]
fn prop_pull_to_par_one_day_before_maturity() {
    check(8, params(), |p| {
        let mut p = p;
        p.fi = 1 + p.fi % 4;
        p.amort_seed |= 1; // no amortization
        p.coupon = p.coupon.min(0.25);
        let mut c = make(&p)?;
        let settle = c.bond.maturity.add_days(-1);
        prop_assume!(settle >= c.bond.issue_date && settle < c.sched.flows.last().unwrap().pay_date);
        prop_assume!(!c.sched.flows.iter().any(|f| f.period_end <= settle && settle < f.pay_date));
        c.settle = settle;
        let clean = clean_price_from_yield(&c.bond, &c.sched, settle, c.y);
        // Remaining flow is one (possibly stub) coupon + principal discounted over < 1 period.
        prop_assert!((clean - 100.0).abs() < 2.0, "clean {clean} one day before maturity");
        // Closer to par than 1 year earlier cannot be asserted generally, but price must be
        // exactly yield-independent to first order: |dP/dy| tiny.
        let dv = risk(&c.bond, &c.sched, settle, c.y).dv01;
        prop_assert!(dv.abs() < 0.01, "dv01 {dv} one day before maturity {:?} {:?}", c.bond, c.sched);
        Ok(())
    });
}

#[test]
fn prop_undiscounted_flows_equal_face_plus_coupons() {
    check(9, params(), |p| {
        let c = make(&p)?;
        let (b, s) = (&c.bond, &c.sched);
        let total_principal: f64 = s.flows.iter().map(|f| f.principal).sum();
        prop_assert!(rel_close(total_principal, b.face, 1e-12), "principal {total_principal} != face {}", b.face);
        let total_coupons: f64 = s.flows.iter().map(|f| f.coupon).sum();
        // y = 0: dirty price is the undiscounted sum of all remaining flows (per 100 face).
        let dirty0 = dirty_price_from_yield(b, s, c.settle, 0.0);
        let remaining: f64 = s.flows.iter().filter(|f| f.pay_date > c.settle).map(|f| f.coupon + f.principal).sum::<f64>()
            * 100.0
            / b.face;
        prop_assert!(rel_close(dirty0, remaining, 1e-12), "{dirty0} vs {remaining}");
        if c.settle <= s.flows[0].pay_date && c.settle < s.flows[0].period_end {
            let all = (b.face + total_coupons) * 100.0 / b.face;
            prop_assert!(rel_close(dirty0, all, 1e-12), "{dirty0} vs face+coupons {all}");
        }
        Ok(())
    });
}

#[test]
fn prop_risk_consistency() {
    check(10, params(), |p| {
        let c = make(&p)?;
        let (b, s) = (&c.bond, &c.sched);
        let r = risk(b, s, c.settle, c.y);
        // dv01 vs central bump-and-reprice (dirty price: accrued independent of yield)
        let h = 1e-5;
        let num = (dirty_price_from_yield(b, s, c.settle, c.y - h) - dirty_price_from_yield(b, s, c.settle, c.y + h)) / (2.0 * h) * 1e-4;
        prop_assert!((r.dv01 - num).abs() <= 1e-5 * r.dv01.abs() + 1e-10, "dv01 {} vs numeric {}", r.dv01, num);
        prop_assert!(r.dv01 >= 0.0);
        // convexity vs second difference
        let hh = 1e-4;
        let p0 = dirty_price_from_yield(b, s, c.settle, c.y);
        let sd = (dirty_price_from_yield(b, s, c.settle, c.y - hh) - 2.0 * p0 + dirty_price_from_yield(b, s, c.settle, c.y + hh)) / (hh * hh);
        prop_assert!((r.convexity - sd / p0).abs() <= 1e-4 * r.convexity.abs() + 1e-4, "convexity {} vs {}", r.convexity, sd / p0);
        prop_assert!(r.convexity >= 0.0);
        // modified = macaulay / (1 + y/f)
        let f = if b.freq == Frequency::AtMaturity { 1.0 } else { b.freq.per_year() as f64 };
        prop_assert!(rel_close(r.modified, r.macaulay / (1.0 + c.y / f), 1e-12));
        // durations bounded by time to maturity for non-negative yield
        let ttm = c.settle.days_until(b.maturity) as f64 / 365.0;
        prop_assert!(r.macaulay >= 0.0);
        // (holds for off-grid first_coupon too now that irregular 2nd periods count as tau < 1)
        prop_assert!(r.macaulay <= ttm * 1.02 + 0.1, "macaulay {} > ttm {}", r.macaulay, ttm);
        if c.y >= 0.0 {
            prop_assert!(r.modified <= ttm * 1.02 + 0.1, "modified {} > ttm {}", r.modified, ttm);
        }
        Ok(())
    });
}

#[test]
fn prop_macaulay_of_zero_equals_time_to_maturity() {
    let st = (1990i32..2040, 1u32..=12, 1u32..=28, 2i32..=18000, 0usize..6, -0.02..0.4f64, 0.0..1.0f64);
    check(11, st, |(y, m, dd, term, di, yld, u)| {
        let issue = d(y, m, dd);
        let mat = issue.add_days(term);
        let b = Bond {
            id: "z".into(),
            face: 100.0,
            coupon_rate: 0.0,
            issue_date: issue,
            maturity: mat,
            freq: Frequency::AtMaturity,
            day_count: DCS[di],
            bdc: BusinessDayConv::Unadjusted,
            first_coupon: None,
            amortization: vec![],
        };
        let s = build_schedule(&b, &Calendar::weekends_only()).unwrap();
        let settle = issue.add_days(((u * term as f64) as i32).min(term - 1));
        let dc = if DCS[di] == DayCount::ActActICMA { DayCount::ActActISDA } else { DCS[di] };
        let t = year_fraction(dc, settle, mat);
        let r = risk(&b, &s, settle, yld);
        prop_assert!((r.macaulay - t).abs() < 1e-12 * t.max(1.0), "macaulay {} vs t {}", r.macaulay, t);
        prop_assert!(rel_close(r.modified, t / (1.0 + yld), 1e-12));
        // closed form price (1+y)^-t * 100
        let px = dirty_price_from_yield(&b, &s, settle, yld);
        prop_assert!(rel_close(px, 100.0 * (1.0 + yld).powf(-t), 1e-12));
        Ok(())
    });
}

#[test]
fn prop_periodic_zero_coupon_macaulay_is_periods_to_maturity() {
    // coupon 0 with periodic freq: only principal flow => macaulay == (w + n - 1)/f in years.
    let st = (1990i32..2040, 1u32..=12, 1u32..=27, 1usize..5, 1i32..=30, -0.02..0.3f64);
    check(12, st, |(y, m, dd, fi, years, yld)| {
        let freq = FREQS[fi];
        let fpy = freq.per_year() as i32;
        let issue = d(y, m, dd);
        let mat = issue.add_months(years * 12);
        let b = Bond {
            id: "pz".into(),
            face: 100.0,
            coupon_rate: 0.0,
            issue_date: issue,
            maturity: mat,
            freq,
            day_count: DayCount::Thirty360US,
            bdc: BusinessDayConv::Unadjusted,
            first_coupon: None,
            amortization: vec![],
        };
        let s = build_schedule(&b, &Calendar::weekends_only()).unwrap();
        let r = risk(&b, &s, issue, yld);
        let want = (years * fpy) as f64 / fpy as f64;
        prop_assert!((r.macaulay - want).abs() < 1e-9, "macaulay {} vs {}", r.macaulay, want);
        Ok(())
    });
}

fn check_schedule(b: &Bond, s: &Schedule) -> Result<(), TestCaseError> {
    let fl = &s.flows;
    prop_assert!(!fl.is_empty());
    prop_assert_eq!(fl[0].period_start, b.issue_date);
    prop_assert_eq!(fl[fl.len() - 1].period_end, b.maturity);
    let mut outstanding = b.face;
    for (i, f) in fl.iter().enumerate() {
        prop_assert!(f.period_start < f.period_end, "empty/negative period at {i}");
        if i > 0 {
            prop_assert_eq!(f.period_start, fl[i - 1].period_end);
            prop_assert!(f.pay_date >= fl[i - 1].pay_date, "pay dates unsorted at {i}");
        }
        prop_assert!(f.coupon >= 0.0 && f.principal >= 0.0 && f.coupon.is_finite());
        prop_assert!(rel_close(f.notional, outstanding, 1e-12), "notional {} vs outstanding {}", f.notional, outstanding);
        prop_assert!(f.ref_start <= f.period_start && f.ref_end >= f.period_end || f.ref_start <= f.period_start, "ref period");
        outstanding -= f.principal;
    }
    prop_assert!(outstanding.abs() <= 1e-9 * b.face, "principal does not sum to face; residual {outstanding}");
    let sum_p: f64 = fl.iter().map(|f| f.principal).sum();
    prop_assert!(rel_close(sum_p, b.face, 1e-12));
    // final flow repays the remaining notional
    prop_assert!(rel_close(fl[fl.len() - 1].principal, fl[fl.len() - 1].notional, 1e-12));
    // amortization dates carry exactly the requested principal
    for &(ad, frac) in &b.amortization {
        let f = fl.iter().find(|f| f.period_end == ad).ok_or_else(|| TestCaseError::fail("amort date missing"))?;
        prop_assert!(rel_close(f.principal, frac * b.face, 1e-12));
    }
    Ok(())
}

#[test]
fn prop_schedule_invariants_incl_amortizing() {
    check(13, params(), |p| {
        let c = make(&p)?;
        check_schedule(&c.bond, &c.sched)?;
        // coupon bound: coupon <= rate * notional * ~(1 + long stub allowance)
        Ok(())
    });
}

#[test]
fn prop_regular_schedule_has_exact_coupon_per_period() {
    let st = (1990i32..2040, 1u32..=12, 1u32..=27, 1usize..5, 1i32..=30, 0.0..0.2f64, 0usize..2);
    check(14, st, |(y, m, dd, fi, years, cpn, dci)| {
        let freq = FREQS[fi];
        let fpy = freq.per_year() as i32;
        let issue = d(y, m, dd);
        let b = Bond {
            id: "r".into(),
            face: 100.0,
            coupon_rate: cpn,
            issue_date: issue,
            maturity: issue.add_months(years * 12),
            freq,
            day_count: [DayCount::Thirty360US, DayCount::ActActICMA][dci],
            bdc: BusinessDayConv::Following,
            first_coupon: None,
            amortization: vec![],
        };
        let s = build_schedule(&b, &Calendar::weekends_only()).unwrap();
        prop_assert_eq!(s.flows.len() as i32, years * fpy);
        for f in &s.flows {
            prop_assert!((f.coupon - 100.0 * cpn / fpy as f64).abs() < 1e-9, "coupon {} vs {}", f.coupon, 100.0 * cpn / fpy as f64);
        }
        Ok(())
    });
}

#[test]
fn prop_price_per_100_invariant_under_face_scaling() {
    check(15, (params(), 0.001..1e7f64), |(p, k)| {
        let c1 = make(&p)?;
        let mut p2 = p.clone();
        p2.face = 1; // 100.0
        let c0 = make(&p2)?;
        // scale the bond's face and amortization-free notionals consistently
        let mut b = c0.bond.clone();
        b.face = 100.0 * k;
        prop_assume!(b.face.is_finite());
        let s = build_schedule(&b, &Calendar::weekends_only()).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assume!(c0.bond.amortization.is_empty());
        let a = clean_price_from_yield(&c0.bond, &c0.sched, c0.settle, c0.y);
        let bb = clean_price_from_yield(&b, &s, c0.settle, c0.y);
        prop_assert!(rel_close(a, bb, 1e-11), "{a} vs {bb} for face {}", b.face);
        let (ra, rb) = (risk(&c0.bond, &c0.sched, c0.settle, c0.y), risk(&b, &s, c0.settle, c0.y));
        prop_assert!(rel_close(ra.dv01, rb.dv01, 1e-11) && rel_close(ra.macaulay, rb.macaulay, 1e-11));
        let _ = c1;
        Ok(())
    });
}

#[test]
fn prop_price_one_agrees_with_direct_pricing_and_roundtrips_price_input() {
    check(16, params(), |p| {
        let c = make(&p)?;
        let cal = Calendar::weekends_only();
        let req = PricingRequest { bond: c.bond.clone(), settle: c.settle, input: QuoteInput::Yield(c.y) };
        let r = price_one(&req, &cal);
        prop_assert!(r.error.is_none(), "unexpected error {:?}", r.error);
        prop_assert!(rel_close(r.clean + r.accrued, r.dirty, 1e-12));
        prop_assert!(r.clean == clean_price_from_yield(&c.bond, &c.sched, c.settle, c.y));
        // price input -> yield output matches the original yield when well conditioned
        let dirty = r.dirty;
        prop_assume!(r.dv01 * 1e4 > 1e-6 * dirty.abs() && dirty > 1e-9);
        let req2 = PricingRequest { bond: c.bond.clone(), settle: c.settle, input: QuoteInput::CleanPrice(r.clean) };
        if r.clean > 0.0 {
            let r2 = price_one(&req2, &cal);
            prop_assert!(r2.error.is_none(), "{:?}", r2.error);
            prop_assert!((r2.ytm - c.y).abs() < 1e-9, "{} vs {}", r2.ytm, c.y);
            prop_assert!(rel_close(r2.dirty, r.dirty, 1e-9));
        }
        Ok(())
    });
}

// ---------------------------------------------------------------------------------------------
// Determinism, ordering, thread-count independence (deterministic LCG corpus)
// ---------------------------------------------------------------------------------------------

fn corpus(n: usize, seed: u64) -> Vec<PricingRequest> {
    let mut r = Lcg(seed);
    (0..n)
        .map(|i| {
            let issue = d(1995 + (r.next() * 40.0) as i32, 1 + (r.next() * 12.0) as u32, 1 + (r.next() * 28.0) as u32);
            let term = 30 + (r.next() * 14000.0) as i32;
            let freq = FREQS[(r.next() * 5.0) as usize];
            let zero = freq == Frequency::AtMaturity;
            let bond = Bond {
                id: format!("B{i}"),
                face: FACES[(r.next() * 5.0) as usize],
                coupon_rate: if zero { 0.0 } else { r.next() * 0.15 },
                issue_date: issue,
                maturity: issue.add_days(term),
                freq,
                day_count: DCS[(r.next() * 6.0) as usize],
                bdc: BDCS[(r.next() * 4.0) as usize],
                first_coupon: None,
                amortization: vec![],
            };
            let settle = issue.add_days((r.next() * (term - 1) as f64) as i32);
            // sprinkle in a few invalid rows
            let input = match i % 17 {
                5 => QuoteInput::Yield(f64::NAN),
                9 => QuoteInput::CleanPrice(-3.0),
                13 => QuoteInput::Yield(f64::INFINITY),
                k if k % 2 == 0 => QuoteInput::Yield(-0.01 + r.next() * 0.2),
                _ => QuoteInput::CleanPrice(60.0 + r.next() * 60.0),
            };
            PricingRequest { bond, settle, input }
        })
        .collect()
}

fn bits(r: &PricingResult) -> Vec<u64> {
    vec![
        r.clean.to_bits(),
        r.dirty.to_bits(),
        r.accrued.to_bits(),
        r.ytm.to_bits(),
        r.macaulay.to_bits(),
        r.modified.to_bits(),
        r.convexity.to_bits(),
        r.dv01.to_bits(),
        r.elasticity.to_bits(),
    ]
}

#[test]
fn batch_is_bitwise_deterministic_across_runs_and_thread_counts_and_ordered() {
    let reqs = corpus(3000, 12345);
    let cal = Calendar::weekends_only();
    let run = |threads: usize| -> Vec<PricingResult> {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        pool.install(|| price_batch(&reqs, &cal))
    };
    let base = run(1);
    let again = run(1);
    let eight = run(8);
    let global = price_batch(&reqs, &cal);
    assert_eq!(base.len(), reqs.len());
    let mut errors = 0;
    for (i, r) in base.iter().enumerate() {
        assert_eq!(r.id, reqs[i].bond.id, "order not preserved at {i}");
        for other in [&again[i], &eight[i], &global[i]] {
            assert_eq!(r.id, other.id);
            assert_eq!(r.error, other.error, "row {i}");
            assert_eq!(bits(r), bits(other), "row {i} differs bitwise");
        }
        if r.error.is_some() {
            errors += 1;
        }
        // batch == one-at-a-time
        let single = price_one(&reqs[i], &cal);
        assert_eq!(bits(r), bits(&single), "row {i} batch != single");
    }
    assert!(errors >= 3000 / 17, "expected the planted invalid rows to be errors, got {errors}");
}

/// The batch pipeline step by step through the public API on the FULL schedule (how `price_one`
/// worked before it skipped settled flows and fused the pricing passes). Returns the nine
/// output values or the error text.
fn reference_price_one(req: &PricingRequest, cal: &Calendar) -> Result<[f64; 9], String> {
    let b = &req.bond;
    b.validate().map_err(|e| e.to_string())?;
    let s = req.settle;
    let sched = build_schedule(b, cal).map_err(|e| e.to_string())?;
    if sched.flows.last().map_or(true, |f| f.pay_date <= s) {
        return Err("final payment".into());
    }
    let (clean, ytm) = match req.input {
        QuoteInput::Yield(y) => (clean_price_from_yield(b, &sched, s, y), y),
        QuoteInput::CleanPrice(p) => (p, yield_from_clean_price(b, &sched, s, p).map_err(|e| e.to_string())?),
        QuoteInput::ZSpread(_) => return Err("z_spread quotes need a curve".into()),
    };
    let accrued = accrued_interest(b, &sched, s);
    let dirty = match req.input {
        QuoteInput::Yield(_) => dirty_price_from_yield(b, &sched, s, ytm),
        QuoteInput::CleanPrice(_) | QuoteInput::ZSpread(_) => clean + accrued,
    };
    let r = risk(b, &sched, s, ytm);
    let el = price_yield_elasticity(b, &sched, s, ytm);
    Ok([clean, dirty, accrued, ytm, r.macaulay, r.modified, r.convexity, r.dv01, el])
}

#[test]
fn prop_fast_batch_path_is_bitwise_equal_to_full_schedule_reference() {
    // Covers settled-flow skipping (any settle, payment lags via BDCs), amortization, first
    // coupons and both quote types, with and without holidays.
    let hol = Calendar::with_holidays((0..4000).map(|k| d(1990, 1, 1).add_days(k * 7 + (k % 5))).collect());
    check(31, params(), |p| {
        let c = make(&p)?;
        for cal in [Calendar::weekends_only(), hol.clone()] {
            let yreq = PricingRequest { bond: c.bond.clone(), settle: c.settle, input: QuoteInput::Yield(c.y) };
            let mut reqs = vec![yreq];
            if let Ok(v) = reference_price_one(&reqs[0], &cal) {
                if v[0] > 0.0 && v[0].is_finite() {
                    reqs.push(PricingRequest { bond: c.bond.clone(), settle: c.settle, input: QuoteInput::CleanPrice(v[0]) });
                }
            }
            for req in &reqs {
                let fast = price_one(req, &cal);
                match reference_price_one(req, &cal) {
                    Ok(v) if v.iter().all(|x| x.is_finite()) => {
                        prop_assert!(fast.error.is_none(), "unexpected error {:?}", fast.error);
                        let want: Vec<u64> = v.iter().map(|x| x.to_bits()).collect();
                        prop_assert_eq!(bits(&fast), want);
                    }
                    _ => prop_assert!(fast.error.is_some(), "reference failed but fast path priced"),
                }
            }
        }
        Ok(())
    });
}

#[test]
fn owned_batch_equals_borrowed_batch() {
    let reqs = corpus(3000, 777);
    let cal = Calendar::weekends_only();
    let a = price_batch(&reqs, &cal);
    let b = price_batch_owned(reqs, &cal);
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(&b) {
        assert_eq!(x.id, y.id);
        assert_eq!(x.error, y.error);
        assert_eq!(bits(x), bits(y));
    }
}

// ---------------------------------------------------------------------------------------------
// Hand-verified textbook values
// ---------------------------------------------------------------------------------------------

fn semi(coupon: f64, years: i32) -> (Bond, Schedule, Date) {
    let issue = d(2020, 1, 15);
    let b = Bond {
        id: "tb".into(),
        face: 100.0,
        coupon_rate: coupon,
        issue_date: issue,
        maturity: issue.add_months(12 * years),
        freq: Frequency::SemiAnnual,
        day_count: DayCount::Thirty360US,
        bdc: BusinessDayConv::Unadjusted,
        first_coupon: None,
        amortization: vec![],
    };
    let s = build_schedule(&b, &Calendar::weekends_only()).unwrap();
    (b, s, issue)
}

#[test]
fn textbook_values() {
    // 5% semi-annual, 2 years, yield 6%: 2.5*a(4,3%) + 100/1.03^4 = 98.1415 (standard textbook).
    let (b, s, t0) = semi(0.05, 2);
    assert!((clean_price_from_yield(&b, &s, t0, 0.06) - 98.1415).abs() < 5e-5);
    // 8% semi-annual, 5 years, yield 10%: 92.2782 (textbook "92.28").
    let (b, s, t0) = semi(0.08, 5);
    assert!((clean_price_from_yield(&b, &s, t0, 0.10) - 92.2783).abs() < 1e-4);
    // premium: 8% at 6% for 5 years = 108.5302
    assert!((clean_price_from_yield(&b, &s, t0, 0.06) - 108.5302).abs() < 5e-5);
    // par at coupon
    assert!((clean_price_from_yield(&b, &s, t0, 0.08) - 100.0).abs() < 1e-10);
    // yield from textbook price
    let y = yield_from_clean_price(&b, &s, t0, 92.2782).unwrap();
    assert!((y - 0.10).abs() < 1e-6);
    // 6% semi, 30/360: settle Mar 15 between Jan 15 and Jul 15 coupons => 60/180 * 3 = 1.0
    let (b, s, _) = semi(0.06, 10);
    assert!((accrued_interest(&b, &s, d(2020, 3, 15)) - 1.0).abs() < 1e-12);
    // 6% with 30/360 US: accrued Jan 15 -> Apr 15 = 90/360*6 = 1.5
    assert!((accrued_interest(&b, &s, d(2020, 4, 15)) - 1.5).abs() < 1e-12);
    // 3-year zero at 5% annual compounding: 100/1.05^3 = 86.3838
    let z = Bond {
        id: "z".into(),
        face: 100.0,
        coupon_rate: 0.0,
        issue_date: d(2020, 1, 1),
        maturity: d(2023, 1, 1),
        freq: Frequency::AtMaturity,
        day_count: DayCount::Thirty360US,
        bdc: BusinessDayConv::Unadjusted,
        first_coupon: None,
        amortization: vec![],
    };
    let zs = build_schedule(&z, &Calendar::weekends_only()).unwrap();
    assert!((clean_price_from_yield(&z, &zs, d(2020, 1, 1), 0.05) - 86.3838).abs() < 5e-5);
    // Modified duration of a par bond 10y 8% semi ~ 6.8 (textbook 6.81)
    let (b, s, t0) = semi(0.08, 10);
    let r = risk(&b, &s, t0, 0.08);
    assert!((r.modified - 6.7952).abs() < 1e-3, "{}", r.modified);
    assert!((r.dv01 - 0.067952).abs() < 1e-5);
}

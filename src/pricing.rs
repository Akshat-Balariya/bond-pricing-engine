//! CONTRACT (frozen signatures; owner: agent "pricing").
//! All prices are per 100 of ORIGINAL face. Yield is an annual decimal, compounded at the bond's
//! coupon frequency (street convention; for `AtMaturity` use annual compounding, discount
//! factor (1+y)^-t with t = year fraction settle->pay under the bond's day count, ACT/ACT ICMA
//! falls back to ACT/ACT ISDA for t).
//! Standard bond-market formula: for each future flow k, t_k measured in coupon periods from
//! settle (first period fractional: w = accrual fraction remaining, using periods not years),
//! DF_k = (1 + y/f)^-(w + k - 1). Flows with pay_date <= settle are excluded.
//! Dirty = PV of flows. Accrued = coupon accrued from the current period start to settle on the
//! outstanding notional using the bond's day count (ICMA uses ref period). Clean = dirty - accrued.
//! Yield solve: Newton with analytic derivative, safeguarded by bisection/Brent bracket;
//! tolerance 1e-12 on yield, max 100 iterations; Err(NoConvergence) if price unattainable.

use crate::date::Date;
use crate::daycount::{day_count, year_fraction, year_fraction_icma, DayCount};
use crate::error::{Error, Result};
use crate::schedule::{Bond, CashFlow, Schedule};

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Risk {
    pub macaulay: f64,
    /// Modified duration (years) = macaulay / (1 + y/f).
    pub modified: f64,
    pub convexity: f64,
    /// Price change per 1bp yield rise, per 100 face (positive number = loss).
    pub dv01: f64,
}

/// Pre-computed, allocation-free pricing context for one (bond, schedule, settle).
/// Exponent of future flow k (k = 0 first) is `w + k` periods (periodic bonds) or the
/// ACT year fraction settle->pay (AtMaturity bonds).
#[derive(Copy, Clone)]
struct Ctx {
    /// Index of the first future flow (pay_date > settle).
    first: usize,
    /// Remaining fraction of the current period (in periods).
    w: f64,
    /// Compounding frequency (1.0 for AtMaturity annual compounding).
    f: f64,
    zero: bool,
    /// 100 / face.
    scale: f64,
    dc: DayCount,
    settle: Date,
}

#[inline]
fn is_30_360(dc: DayCount) -> bool {
    matches!(dc, DayCount::Thirty360US | DayCount::Thirty360E)
}

#[inline]
fn dc_days(dc: DayCount, a: Date, b: Date) -> f64 {
    if is_30_360(dc) {
        day_count(dc, a, b) as f64
    } else {
        a.days_until(b) as f64
    }
}

#[inline]
fn make_ctx(bond: &Bond, sched: &Schedule, settle: Date) -> Option<Ctx> {
    let flows = &sched.flows;
    let first = flows.partition_point(|c| c.pay_date <= settle);
    if first >= flows.len() {
        return None;
    }
    let py = bond.freq.per_year();
    let zero = py == 0;
    let f = if zero { 1.0 } else { py as f64 };
    let w = if zero {
        0.0
    } else {
        let c = &flows[first];
        if settle >= c.period_end {
            0.0
        } else {
            // Denominator is the REGULAR (reference/quasi) period, not the stub itself: a short
            // first stub must discount over a fraction (<1) of a regular period, otherwise a
            // 1-day stub would be treated as a full coupon period away. Equal to the period for
            // regular periods. For a long first stub the numerator may exceed the denominator.
            let denom = dc_days(bond.day_count, c.ref_start, c.ref_end);
            if denom > 0.0 {
                dc_days(bond.day_count, settle, c.period_end) / denom
            } else {
                1.0
            }
        }
    };
    Some(Ctx { first, w, f, zero, scale: 100.0 / bond.face, dc: bond.day_count, settle })
}

#[inline]
fn zero_t(ctx: &Ctx, c: &CashFlow) -> f64 {
    let dc = if ctx.dc == DayCount::ActActICMA { DayCount::ActActISDA } else { ctx.dc };
    year_fraction(dc, ctx.settle, c.pay_date)
}

/// Price only (per 100 face, unscaled sum multiplied by scale).
#[inline]
fn price_core(ctx: &Ctx, flows: &[CashFlow], y: f64) -> f64 {
    let a = 1.0 + y / ctx.f;
    let mut s0 = 0.0;
    if ctx.zero {
        let la = a.ln();
        for c in &flows[ctx.first..] {
            let t = zero_t(ctx, c);
            s0 += (c.coupon + c.principal) * (-t * la).exp();
        }
    } else {
        let v = 1.0 / a;
        let mut df = v.powf(ctx.w);
        for c in &flows[ctx.first..] {
            s0 += (c.coupon + c.principal) * df;
            df *= v;
        }
    }
    s0 * ctx.scale
}

/// Single pass: returns (P, dP/dy, d2P/dy2, sum e*PV (period units)) all per 100 face.
#[inline]
fn derivs_core(ctx: &Ctx, flows: &[CashFlow], y: f64) -> (f64, f64, f64, f64) {
    let a = 1.0 + y / ctx.f;
    let v = 1.0 / a;
    let (mut s0, mut s1, mut s2) = (0.0, 0.0, 0.0);
    if ctx.zero {
        let la = a.ln();
        for c in &flows[ctx.first..] {
            let e = zero_t(ctx, c);
            let pv = (c.coupon + c.principal) * (-e * la).exp();
            s0 += pv;
            s1 += e * pv;
            s2 += e * (e + 1.0) * pv;
        }
    } else {
        let mut df = v.powf(ctx.w);
        let mut e = ctx.w;
        for c in &flows[ctx.first..] {
            let pv = (c.coupon + c.principal) * df;
            s0 += pv;
            s1 += e * pv;
            s2 += e * (e + 1.0) * pv;
            df *= v;
            e += 1.0;
        }
    }
    let k = ctx.scale;
    (
        s0 * k,
        -s1 * k * v / ctx.f,
        s2 * k * v * v / (ctx.f * ctx.f),
        s1 * k,
    )
}

/// Accrued interest per 100 face at `settle` (0 on a coupon date / for zero-coupon bonds).
#[inline]
pub fn accrued_interest(bond: &Bond, sched: &Schedule, settle: Date) -> f64 {
    let py = bond.freq.per_year();
    if py == 0 {
        return 0.0;
    }
    let flows = &sched.flows;
    let first = flows.partition_point(|c| c.pay_date <= settle);
    if first >= flows.len() {
        return 0.0;
    }
    let c = &flows[first];
    if settle <= c.period_start {
        return 0.0;
    }
    let s = if settle > c.period_end { c.period_end } else { settle };
    let yf = if bond.day_count == DayCount::ActActICMA {
        year_fraction_icma(c.period_start, s, c.ref_start, c.ref_end, py)
    } else {
        year_fraction(bond.day_count, c.period_start, s)
    };
    bond.coupon_rate * c.notional * yf * 100.0 / bond.face
}

#[inline]
pub fn dirty_price_from_yield(bond: &Bond, sched: &Schedule, settle: Date, ytm: f64) -> f64 {
    match make_ctx(bond, sched, settle) {
        Some(ctx) => price_core(&ctx, &sched.flows, ytm),
        None => 0.0,
    }
}

#[inline]
pub fn clean_price_from_yield(bond: &Bond, sched: &Schedule, settle: Date, ytm: f64) -> f64 {
    dirty_price_from_yield(bond, sched, settle, ytm) - accrued_interest(bond, sched, settle)
}

pub fn yield_from_clean_price(bond: &Bond, sched: &Schedule, settle: Date, clean: f64) -> Result<f64> {
    let fail = |m: &str| Error::NoConvergence(m.to_string());
    let ctx = make_ctx(bond, sched, settle).ok_or_else(|| fail("no future cash flows"))?;
    if !clean.is_finite() {
        return Err(fail("non-finite price"));
    }
    let target = clean + accrued_interest(bond, sched, settle);
    if !(target > 0.0) {
        return Err(fail("price <= 0 is unattainable"));
    }
    let flows = &sched.flows;
    let mut lo = -0.99 * ctx.f;
    let mut hi = 10.0_f64;
    let mut y = if bond.coupon_rate > lo + 1e-3 && bond.coupon_rate < hi { bond.coupon_rate } else { 0.05 };
    if y <= lo || y >= hi {
        y = 0.5 * (lo + hi);
    }
    let mut converged = false;
    // Safeguarded Newton (Numerical Recipes `rtsafe`): fall back to bisection whenever the Newton
    // step leaves the bracket or does not shrink fast enough. Guarantees convergence even for
    // extremely steep price curves where plain Newton creeps by ~1/duration per step.
    let mut dxold = hi - lo;
    let mut dx = dxold;
    for _ in 0..200 {
        let (p, d1, _, _) = derivs_core(&ctx, flows, y);
        let fv = p - target;
        if fv == 0.0 {
            converged = true;
            break;
        }
        if fv > 0.0 {
            lo = y;
        } else {
            hi = y;
        }
        let newton = y - fv / d1;
        let use_newton = d1.is_finite()
            && d1 != 0.0
            && newton.is_finite()
            && newton > lo
            && newton < hi
            && (2.0 * fv).abs() <= (dxold * d1).abs();
        let yn = if use_newton {
            dxold = dx;
            dx = fv / d1;
            newton
        } else {
            dxold = dx;
            dx = 0.5 * (hi - lo);
            lo + dx
        };
        let dy = (yn - y).abs();
        y = yn;
        if dy < 1e-13 || hi - lo < 1e-13 {
            converged = true;
            break;
        }
    }
    if !converged {
        return Err(fail("max iterations reached"));
    }
    let p = price_core(&ctx, flows, y);
    if !p.is_finite() || (p - target).abs() > 1e-7 * target.max(1.0) {
        return Err(fail("price outside attainable range for yields in (-0.99*f, 10]"));
    }
    Ok(y)
}

pub fn risk(bond: &Bond, sched: &Schedule, settle: Date, ytm: f64) -> Risk {
    let zero = Risk { macaulay: 0.0, modified: 0.0, convexity: 0.0, dv01: 0.0 };
    let ctx = match make_ctx(bond, sched, settle) {
        Some(c) => c,
        None => return zero,
    };
    let (p, d1, d2, s1) = derivs_core(&ctx, &sched.flows, ytm);
    if !(p != 0.0) || !p.is_finite() {
        return zero;
    }
    let mac = s1 / p / ctx.f;
    Risk {
        macaulay: mac,
        modified: mac / (1.0 + ytm / ctx.f),
        convexity: d2 / p,
        dv01: -d1 * 1e-4,
    }
}

/// Price sensitivity ("elasticity") d ln(P)/d ln(1+y/f) approximated from modified duration:
/// returns -(modified duration) * y  i.e. % price change per 1% relative yield change.
pub fn price_yield_elasticity(bond: &Bond, sched: &Schedule, settle: Date, ytm: f64) -> f64 {
    -risk(bond, sched, settle, ytm).modified * ytm
}

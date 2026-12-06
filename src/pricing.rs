//! CONTRACT (frozen signatures; owner: agent "pricing").
//! All prices are per 100 of ORIGINAL face. Yield is an annual decimal, compounded at the bond's
//! coupon frequency (street convention; for `AtMaturity` use annual compounding, discount
//! factor (1+y)^-t with t = year fraction settle->pay under the bond's day count, ACT/ACT ICMA
//! falls back to ACT/ACT ISDA for t).
//! Standard bond-market formula: DF_k = (1 + y/f)^-e_k, where e_k is the time in REGULAR coupon
//! periods from settle to the flow's UNADJUSTED period end, measured on the quasi-coupon grid:
//! * within one quasi-period [qs, qe] the fraction of [a, b] is days(a,b)/days(qs,qe) for ACT
//!   conventions and (pos(b)-pos(a))/(360/f) with pos(x) = min(d30(qs,x), 360/f) for 30/360
//!   (Excel/SIFMA: E = 360/f, DSC = E - A, so w = 1 exactly on a coupon date);
//! * a long first period sums its quasi-periods; an irregular (off-grid `first_coupon`) second
//!   period contributes its own fraction tau < 1 instead of a full period.
//! So e = w for the flow whose accrual period contains settle, then e += tau_k per later period
//! (tau = 1 for regular periods). Flows with pay_date <= settle are excluded (cash entitlement).
//! Payment-lag states (business-day adjusted pay dates):
//! * pending: period_end <= settle < pay_date -> the coupon is owed to the buyer and due now:
//!   discounted with exponent 0; later flows use the fraction remaining of the period that
//!   actually contains settle (NOT a full period). Accrued includes the full pending coupon.
//! * paid early (Preceding/ModifiedFollowing): pay_date <= settle < period_end -> the seller has
//!   received a coupon that covers days after settle: accrued is NEGATIVE (ICMA ex-coupon
//!   convention: -(coupon not yet earned)). Both choices keep the clean price continuous.
//! Dirty = PV of flows. Accrued = coupon accrued from the current period start to settle on the
//! outstanding notional using the bond's day count (ICMA: exact sum over quasi-periods for long
//! stubs). Clean = dirty - accrued. Yields with 1 + y/f <= 0 give NaN.
//! Yield solve: Newton with analytic derivative, safeguarded by bisection/Brent bracket;
//! tolerance 1e-12 on yield, max 100 iterations; Err(NoConvergence) if price unattainable.

use std::sync::atomic::{AtomicU8, Ordering};

use crate::date::Date;
use crate::daycount::{day_count, year_fraction, year_fraction_icma, DayCount};
use crate::error::{Error, Result};
use crate::schedule::{quasi_date, Bond, CashFlow, Grid, Schedule};

/// How yields discount cash flows.
/// * `Street` (default): exponents count regular coupon periods (Excel / SIFMA / Bloomberg YAS style).
/// * `QuantLib`: exponent = frequency * day-count year fraction, as `ql.InterestRate(y, dc, Compounded, f)`
///   does (ACT/ACT ICMA is identical in both conventions and is not changed).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum YieldConvention {
    Street,
    QuantLib,
}

static YIELD_CONVENTION: AtomicU8 = AtomicU8::new(0);

/// Process-wide setting, normally set once at start-up (the CLI flag `--yield-convention`).
pub fn set_yield_convention(c: YieldConvention) {
    YIELD_CONVENTION.store(c as u8, Ordering::Relaxed);
}

pub fn yield_convention() -> YieldConvention {
    if YIELD_CONVENTION.load(Ordering::Relaxed) == 1 { YieldConvention::QuantLib } else { YieldConvention::Street }
}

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
/// Periodic bonds: flows `first..disc` are pending (exponent 0); flow `disc` has exponent `w`,
/// flow `disc+1` has `w + tau`, every later flow one more period. AtMaturity bonds use the
/// year fraction settle->pay.
#[derive(Clone)]
struct Ctx {
    /// Index of the first future flow (pay_date > settle).
    first: usize,
    /// Index of the first discounted (non-pending) flow; `first <= disc <= n`.
    disc: usize,
    /// Exponent (in periods) of flow `disc`.
    w: f64,
    /// Exponent increment from flow `disc` to `disc + 1` (1.0 unless that period is irregular).
    tau: f64,
    /// Compounding frequency (1.0 for AtMaturity annual compounding).
    f: f64,
    zero: bool,
    /// 100 / face.
    scale: f64,
    dc: DayCount,
    settle: Date,
    /// QuantLib convention only: exponent (in compounding periods) of flow `first + j`, i.e.
    /// `f * yearfraction(dc, prev_pay, pay)` accumulated from settlement. Empty = street convention.
    ex: Vec<f64>,
}

#[inline]
fn is_30_360(dc: DayCount) -> bool {
    matches!(dc, DayCount::Thirty360US | DayCount::Thirty360E)
}

/// Fraction of quasi-coupon period [qs, qe] covered by [a, b] (clamped into it), in periods.
/// ACT conventions: actual days / actual quasi-period days. 30/360: nominal quasi-period length
/// E = 360/f and positions A = min(d30(qs, x), E) (Excel/SIFMA DSC = E - A), so a full quasi
/// period is exactly 1 and the remaining fraction on a coupon date is exactly 1.
#[inline]
fn seg(dc: DayCount, py: u32, qs: Date, qe: Date, a: Date, b: Date) -> f64 {
    let a = if a < qs { qs } else { a };
    let b = if b > qe { qe } else { b };
    if b <= a {
        return 0.0;
    }
    if is_30_360(dc) {
        let e = 360.0 / f64::from(py);
        let pos = |x: Date| if x >= qe { e } else { (day_count(dc, qs, x) as f64).clamp(0.0, e) };
        (pos(b) - pos(a)) / e
    } else {
        let den = qs.days_until(qe) as f64;
        if den > 0.0 {
            a.days_until(b) as f64 / den
        } else {
            1.0
        }
    }
}

/// Time in regular periods covered by [a, b] (a <= b <= period_end) within accrual period `i`,
/// summed over its quasi-coupon periods. O(1) unless [a, b] reaches before the period's first
/// quasi-period (long first stub, or settle before issue) where the quasi grid is walked back.
/// `off` is the number of leading flows of the full schedule not present in `flows`.
fn periods_between(bond: &Bond, flows: &[CashFlow], off: usize, i: usize, a: Date, b: Date) -> f64 {
    let c = &flows[i];
    let py = bond.freq.per_year();
    if b <= a {
        return 0.0;
    }
    if c.ref_end == c.period_end && a >= c.ref_start {
        return seg(bond.day_count, py, c.ref_start, c.ref_end, a, b);
    }
    let n = flows.len() + off;
    let grid = Grid::new(bond);
    let mut t = 0.0;
    let mut qe = c.period_end;
    // Bounded walk (validated bonds have < 12 * 1000 periods; settle may precede issue a bit).
    for j in 1..200_000 {
        let qs = quasi_date(bond, &grid, n, i + off, c.period_end, j);
        if qe <= a {
            break;
        }
        if qs < b {
            t += seg(bond.day_count, py, qs, qe, a, b);
        }
        if qs <= a || qs >= qe {
            break;
        }
        qe = qs;
    }
    t
}

/// Length of accrual period `i` in regular periods (1.0 for regular periods).
#[inline]
fn period_len(bond: &Bond, flows: &[CashFlow], off: usize, i: usize) -> f64 {
    let c = &flows[i];
    if c.ref_start == c.period_start && c.ref_end == c.period_end {
        1.0
    } else {
        periods_between(bond, flows, off, i, c.period_start, c.period_end)
    }
}

#[inline]
fn make_ctx(bond: &Bond, flows: &[CashFlow], off: usize, settle: Date) -> Option<Ctx> {
    let n = flows.len();
    let first = flows.partition_point(|c| c.pay_date <= settle);
    if first >= n {
        return None;
    }
    let py = bond.freq.per_year();
    let scale = 100.0 / bond.face;
    if py == 0 {
        return Some(Ctx {
            first,
            disc: first,
            w: 0.0,
            tau: 1.0,
            f: 1.0,
            zero: true,
            scale,
            dc: bond.day_count,
            settle,
            ex: Vec::new(),
        });
    }
    // Accrual period containing settle (n if settle >= maturity while the final pay date,
    // rolled forward, is still pending).
    let p = if flows[first].period_end > settle && (first == 0 || flows[first - 1].period_end <= settle) {
        first // common case: no payment lag around settle
    } else {
        flows.partition_point(|c| c.period_end <= settle)
    };
    let (disc, w) = if p >= n {
        (n, 0.0)
    } else {
        let c = &flows[p];
        let base = periods_between(bond, flows, off, p, settle, c.period_end);
        if p >= first {
            (p, base)
        } else {
            // Flows p..first-1 were paid early (pay_date <= settle < period_end).
            let mut e = base;
            for j in p + 1..=first {
                e += period_len(bond, flows, off, j);
            }
            (first, e)
        }
    };
    let tau = if disc + 1 < n { period_len(bond, flows, off, disc + 1) } else { 1.0 };
    let mut ctx = Ctx { first, disc, w, tau, f: py as f64, zero: false, scale, dc: bond.day_count, settle, ex: Vec::new() };
    if yield_convention() == YieldConvention::QuantLib && bond.day_count != DayCount::ActActICMA {
        // QuantLib `InterestRate::compounded` discounting: each flow is discounted over
        // yearfraction(dc, previous pay date, pay date) (the first from settlement) at (1+y/f)^-(f*t).
        let mut e = 0.0;
        let mut prev = settle;
        let mut is_first = true;
        ctx.ex = flows[first..]
            .iter()
            .map(|c| {
                if is_first && settle > c.period_start {
                    // Remaining part of the current period = whole period minus the accrued part
                    // (differs from settle->pay only for non-additive 30/360 month-end dates).
                    let whole = year_fraction(bond.day_count, c.period_start, c.pay_date);
                    let part = year_fraction(bond.day_count, c.period_start, settle);
                    e += ctx.f * (whole - part);
                } else {
                    e += ctx.f * year_fraction(bond.day_count, prev, c.pay_date);
                }
                is_first = false;
                prev = c.pay_date;
                e
            })
            .collect();
        ctx.disc = first;
    }
    Some(ctx)
}

#[inline]
fn zero_t(ctx: &Ctx, c: &CashFlow) -> f64 {
    let dc = if ctx.dc == DayCount::ActActICMA { DayCount::ActActISDA } else { ctx.dc };
    year_fraction(dc, ctx.settle, c.pay_date)
}

/// Discount exponent of flow `first + j`: periods (QuantLib) or years (zero-coupon, annual compounding).
#[inline]
fn flow_exp(ctx: &Ctx, j: usize, c: &CashFlow) -> f64 {
    if ctx.zero { zero_t(ctx, c) } else { ctx.ex[j] }
}

/// Price only (per 100 face, unscaled sum multiplied by scale).
#[inline]
fn price_core(ctx: &Ctx, flows: &[CashFlow], y: f64) -> f64 {
    let a = 1.0 + y / ctx.f;
    if !(a > 0.0) {
        return f64::NAN;
    }
    let mut s0 = 0.0;
    if ctx.zero || !ctx.ex.is_empty() {
        let la = a.ln();
        for (j, c) in flows[ctx.first..].iter().enumerate() {
            let t = flow_exp(ctx, j, c);
            s0 += (c.coupon + c.principal) * (-t * la).exp();
        }
    } else {
        for c in &flows[ctx.first..ctx.disc] {
            s0 += c.coupon + c.principal;
        }
        if let Some((c0, rest)) = flows[ctx.disc..].split_first() {
            let v = 1.0 / a;
            let mut df = v.powf(ctx.w);
            s0 += (c0.coupon + c0.principal) * df;
            df *= if ctx.tau == 1.0 { v } else { v.powf(ctx.tau) };
            for c in rest {
                s0 += (c.coupon + c.principal) * df;
                df *= v;
            }
        }
    }
    s0 * ctx.scale
}

/// Single pass: returns (P, dP/dy, d2P/dy2, sum e*PV (period units)) all per 100 face.
#[inline]
fn derivs_core(ctx: &Ctx, flows: &[CashFlow], y: f64) -> (f64, f64, f64, f64) {
    let a = 1.0 + y / ctx.f;
    if !(a > 0.0) {
        return (f64::NAN, f64::NAN, f64::NAN, f64::NAN);
    }
    let v = 1.0 / a;
    let (mut s0, mut s1, mut s2) = (0.0, 0.0, 0.0);
    if ctx.zero || !ctx.ex.is_empty() {
        let la = a.ln();
        for (j, c) in flows[ctx.first..].iter().enumerate() {
            let e = flow_exp(ctx, j, c);
            let pv = (c.coupon + c.principal) * (-e * la).exp();
            s0 += pv;
            s1 += e * pv;
            s2 += e * (e + 1.0) * pv;
        }
    } else {
        for c in &flows[ctx.first..ctx.disc] {
            s0 += c.coupon + c.principal; // exponent 0: no yield sensitivity
        }
        if let Some((c0, rest)) = flows[ctx.disc..].split_first() {
            let mut df = v.powf(ctx.w);
            let mut e = ctx.w;
            let pv = (c0.coupon + c0.principal) * df;
            s0 += pv;
            s1 += e * pv;
            s2 += e * (e + 1.0) * pv;
            df *= if ctx.tau == 1.0 { v } else { v.powf(ctx.tau) };
            e += ctx.tau;
            for c in rest {
                let pv = (c.coupon + c.principal) * df;
                s0 += pv;
                s1 += e * pv;
                s2 += e * (e + 1.0) * pv;
                df *= v;
                e += 1.0;
            }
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

/// Coupon accrued in period `i` from its start to `to` (period_start <= to <= period_end),
/// absolute currency units on the period's outstanding notional.
#[inline]
fn accrued_in_period(bond: &Bond, flows: &[CashFlow], off: usize, i: usize, to: Date) -> f64 {
    let c = &flows[i];
    if to <= c.period_start {
        return 0.0;
    }
    let s = if to > c.period_end { c.period_end } else { to };
    let py = bond.freq.per_year();
    let yf = if bond.day_count == DayCount::ActActICMA {
        if c.ref_end == c.period_end {
            year_fraction_icma(c.period_start, s, c.ref_start, c.ref_end, py)
        } else {
            // Long first stub: exact sum over its quasi-coupon periods.
            periods_between(bond, flows, off, i, c.period_start, s) / f64::from(py)
        }
    } else {
        year_fraction(bond.day_count, c.period_start, s)
    };
    bond.coupon_rate * c.notional * yf
}

/// Accrued interest per 100 face at `settle` (0 on a coupon date / for zero-coupon bonds).
/// = coupon earned but not yet paid to the holder: the full coupon of any pending period
/// (period ended, payment still due) plus accrual in the current period; NEGATIVE when the
/// current period's coupon was already paid early (ex-coupon convention).
#[inline]
pub fn accrued_interest(bond: &Bond, sched: &Schedule, settle: Date) -> f64 {
    accrued_core(bond, &sched.flows, 0, settle)
}

pub(crate) fn accrued_core(bond: &Bond, flows: &[CashFlow], off: usize, settle: Date) -> f64 {
    let py = bond.freq.per_year();
    if py == 0 {
        return 0.0;
    }
    let n = flows.len();
    let first = flows.partition_point(|c| c.pay_date <= settle);
    if first >= n {
        return 0.0;
    }
    let c = &flows[first];
    if c.period_end > settle && (first == 0 || flows[first - 1].period_end <= settle) {
        // Common case: settle inside the accrual period of the next payment.
        return accrued_in_period(bond, flows, off, first, settle) * 100.0 / bond.face;
    }
    let p = flows.partition_point(|c| c.period_end <= settle);
    let mut acc = 0.0;
    for c in &flows[first..p.min(n).max(first)] {
        acc += c.coupon; // pending: fully earned, still owed to the buyer
    }
    if p < n {
        let a = accrued_in_period(bond, flows, off, p, settle);
        if p >= first {
            acc += a;
        } else {
            acc -= flows[p].coupon - a; // paid early: unearned part belongs to the buyer
            for c in &flows[p + 1..first] {
                acc -= c.coupon;
            }
        }
    }
    acc * 100.0 / bond.face
}

#[inline]
pub fn dirty_price_from_yield(bond: &Bond, sched: &Schedule, settle: Date, ytm: f64) -> f64 {
    match make_ctx(bond, &sched.flows, 0, settle) {
        Some(ctx) => price_core(&ctx, &sched.flows, ytm),
        None => 0.0,
    }
}

#[inline]
pub fn clean_price_from_yield(bond: &Bond, sched: &Schedule, settle: Date, ytm: f64) -> f64 {
    dirty_price_from_yield(bond, sched, settle, ytm) - accrued_interest(bond, sched, settle)
}

pub fn yield_from_clean_price(bond: &Bond, sched: &Schedule, settle: Date, clean: f64) -> Result<f64> {
    let ctx = make_ctx(bond, &sched.flows, 0, settle).ok_or_else(|| no_conv("no future cash flows"))?;
    if !clean.is_finite() {
        return Err(no_conv("non-finite price"));
    }
    let target = clean + accrued_interest(bond, sched, settle);
    solve_yield(bond, &ctx, &sched.flows, target)
}

fn no_conv(m: &str) -> Error {
    Error::NoConvergence(m.to_string())
}

/// (P, dP/dy) per 100 face: the first two sums of `derivs_core`, computed identically.
#[inline]
fn price_d1_core(ctx: &Ctx, flows: &[CashFlow], y: f64) -> (f64, f64) {
    let a = 1.0 + y / ctx.f;
    if !(a > 0.0) {
        return (f64::NAN, f64::NAN);
    }
    let v = 1.0 / a;
    let (mut s0, mut s1) = (0.0, 0.0);
    if ctx.zero || !ctx.ex.is_empty() {
        let la = a.ln();
        for (j, c) in flows[ctx.first..].iter().enumerate() {
            let e = flow_exp(ctx, j, c);
            let pv = (c.coupon + c.principal) * (-e * la).exp();
            s0 += pv;
            s1 += e * pv;
        }
    } else {
        for c in &flows[ctx.first..ctx.disc] {
            s0 += c.coupon + c.principal;
        }
        if let Some((c0, rest)) = flows[ctx.disc..].split_first() {
            let mut df = v.powf(ctx.w);
            let mut e = ctx.w;
            let pv = (c0.coupon + c0.principal) * df;
            s0 += pv;
            s1 += e * pv;
            df *= if ctx.tau == 1.0 { v } else { v.powf(ctx.tau) };
            e += ctx.tau;
            for c in rest {
                let pv = (c.coupon + c.principal) * df;
                s0 += pv;
                s1 += e * pv;
                df *= v;
                e += 1.0;
            }
        }
    }
    let k = ctx.scale;
    (s0 * k, -s1 * k * v / ctx.f)
}

/// Yield whose dirty price equals `target` (per 100 face).
fn solve_yield(bond: &Bond, ctx: &Ctx, flows: &[CashFlow], target: f64) -> Result<f64> {
    if !(target > 0.0) {
        return Err(no_conv("price <= 0 is unattainable"));
    }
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
        let (p, d1) = price_d1_core(ctx, flows, y);
        let fv = p - target;
        if fv == 0.0 {
            converged = true;
            break;
        }
        // Price is decreasing in yield. A non-finite price only occurs at extremely low yields
        // (overflow, possibly inf*0 = NaN for zero-amount flows): treat it as "too high".
        if fv > 0.0 || fv.is_nan() {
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
        return Err(no_conv("max iterations reached"));
    }
    let p = price_core(ctx, flows, y);
    if !p.is_finite() || (p - target).abs() > 1e-7 * target.max(1.0) {
        return Err(no_conv("price outside attainable range for yields in (-0.99*f, 10]"));
    }
    Ok(y)
}

pub fn risk(bond: &Bond, sched: &Schedule, settle: Date, ytm: f64) -> Risk {
    let zero = Risk { macaulay: 0.0, modified: 0.0, convexity: 0.0, dv01: 0.0 };
    match make_ctx(bond, &sched.flows, 0, settle) {
        Some(ctx) => risk_from(&ctx, derivs_core(&ctx, &sched.flows, ytm), ytm),
        None => zero,
    }
}

#[inline]
fn risk_from(ctx: &Ctx, (p, d1, d2, s1): (f64, f64, f64, f64), ytm: f64) -> Risk {
    if !(p != 0.0) || !p.is_finite() {
        return Risk { macaulay: 0.0, modified: 0.0, convexity: 0.0, dv01: 0.0 };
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

/// Everything the batch reports for one bond, from one pricing context and one derivative pass.
/// Bitwise identical to calling `clean_price_from_yield` / `yield_from_clean_price`,
/// `accrued_interest`, `dirty_price_from_yield`, `risk` and `price_yield_elasticity` separately.
#[derive(Copy, Clone, Debug)]
pub struct Analytics {
    pub clean: f64,
    pub dirty: f64,
    pub accrued: f64,
    pub ytm: f64,
    pub risk: Risk,
    pub elasticity: f64,
}

/// Quote for `analytics`.
#[derive(Copy, Clone, Debug)]
pub enum Quote {
    Yield(f64),
    CleanPrice(f64),
}

/// See `Analytics`. `flows` may omit `off` fully settled leading flows of the full schedule.
pub fn analytics(bond: &Bond, flows: &[CashFlow], off: usize, settle: Date, q: Quote) -> Result<Analytics> {
    let ctx = make_ctx(bond, flows, off, settle);
    let accrued = accrued_core(bond, flows, off, settle);
    let (ytm, dirty_q) = match q {
        Quote::Yield(y) => (y, None),
        Quote::CleanPrice(clean) => {
            let ctx = ctx.as_ref().ok_or_else(|| no_conv("no future cash flows"))?;
            if !clean.is_finite() {
                return Err(no_conv("non-finite price"));
            }
            (solve_yield(bond, ctx, flows, clean + accrued)?, Some(clean + accrued))
        }
    };
    let zero = Risk { macaulay: 0.0, modified: 0.0, convexity: 0.0, dv01: 0.0 };
    let (p, risk) = match &ctx {
        Some(ctx) => {
            let d = derivs_core(ctx, flows, ytm);
            (d.0, risk_from(ctx, d, ytm))
        }
        None => (0.0, zero),
    };
    let (clean, dirty) = match (q, dirty_q) {
        (Quote::CleanPrice(c), Some(d)) => (c, d),
        _ => (p - accrued, p),
    };
    Ok(Analytics { clean, dirty, accrued, ytm, risk, elasticity: -risk.modified * ytm })
}

/// (clean, accrued, modified duration, convexity) for a yield quote; used by the QuantLib parity test.
#[doc(hidden)]
pub fn analytics_for_test(bond: &Bond, sched: &Schedule, settle: Date, ytm: f64) -> (f64, f64, f64, f64) {
    let a = analytics(bond, &sched.flows, 0, settle, Quote::Yield(ytm)).expect("analytics");
    (a.clean, a.accrued, a.risk.modified, a.risk.convexity)
}

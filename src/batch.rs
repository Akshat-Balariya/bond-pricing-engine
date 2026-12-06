//! CONTRACT (frozen signatures; owner: agent "cli-batch").
//! Per-row pricing never panics: failures are captured in `PricingResult::error`.
//! Output order == input order (deterministic). Uses rayon `par_iter` for batches.

use crate::calendar::Calendar;
use crate::curve::{self, Curve};
use crate::date::Date;
use crate::pricing::{self, Quote};
use crate::schedule::{build_validated, Bond};
use rayon::prelude::*;
use std::panic::{catch_unwind, AssertUnwindSafe};

#[derive(Clone, Debug)]
pub enum QuoteInput {
    Yield(f64),
    CleanPrice(f64),
    /// Spread (decimal) over the zero curve given with `--curve`; needs a curve.
    ZSpread(f64),
}

#[derive(Clone, Debug)]
pub struct PricingRequest {
    pub bond: Bond,
    pub settle: Date,
    pub input: QuoteInput,
}

#[derive(Clone, Debug, Default)]
pub struct PricingResult {
    pub id: String,
    pub clean: f64,
    pub dirty: f64,
    pub accrued: f64,
    pub ytm: f64,
    pub macaulay: f64,
    pub modified: f64,
    pub convexity: f64,
    pub dv01: f64,
    pub elasticity: f64,
    pub error: Option<String>,
}

fn fail(id: String, msg: String) -> PricingResult {
    PricingResult { id, error: Some(msg), ..Default::default() }
}

/// Prices one request; the result's `id` is left empty for the caller to fill.
fn price_one_inner(req: &PricingRequest, cal: &Calendar, curve: Option<&Curve>) -> Result<PricingResult, String> {
    let b = &req.bond;
    b.validate().map_err(|e| e.to_string())?;
    if i64::from(req.settle.0).abs() > 100_000_000 || i64::from(b.issue_date.0) - i64::from(req.settle.0) > 400_000 {
        return Err(format!("settle date {} is out of the supported range", req.settle));
    }
    if req.settle >= b.maturity {
        return Err(format!("settle date {} is not before maturity {}", req.settle, b.maturity));
    }
    let s = req.settle;
    // Flows fully settled before `s` are not materialized (`off` of them): pricing never reads them.
    let (sched, off) = build_validated(b, cal, Some(s)).map_err(|e| e.to_string())?;
    // A business-day-adjusted final payment (e.g. Preceding) can fall on/before settle even though
    // settle < maturity: nothing is left to price, so report it rather than return a price of 0.
    if sched.flows.last().map_or(true, |f| f.pay_date <= s) {
        return Err(format!("settle date {} is on/after the final payment date", s));
    }
    let q = match req.input {
        QuoteInput::Yield(y) => {
            if !y.is_finite() || y <= -1.0 {
                return Err(format!("invalid yield {y}"));
            }
            Quote::Yield(y)
        }
        QuoteInput::CleanPrice(p) => {
            if !p.is_finite() || p <= 0.0 {
                return Err(format!("invalid clean price {p}"));
            }
            Quote::CleanPrice(p)
        }
        QuoteInput::ZSpread(z) => {
            let c = curve.ok_or_else(|| "z_spread quote needs a zero curve (--curve)".to_string())?;
            if !z.is_finite() || z.abs() > 5.0 {
                return Err(format!("invalid z-spread {z}"));
            }
            let dirty = curve::dirty_from_zspread(b, &sched.flows, s, c, z);
            let accrued = pricing::accrued_core(b, &sched.flows, off, s);
            let clean = dirty - accrued;
            if !(clean > 0.0) {
                return Err(format!("curve price {clean} is not positive"));
            }
            Quote::CleanPrice(clean)
        }
    };
    let a = pricing::analytics(b, &sched.flows, off, s, q).map_err(|e| e.to_string())?;
    let r = a.risk;
    let all = [a.clean, a.dirty, a.accrued, a.ytm, r.macaulay, r.modified, r.convexity, r.dv01, a.elasticity];
    if all.iter().any(|v| !v.is_finite()) {
        return Err("non-finite result".to_string());
    }
    Ok(PricingResult {
        id: String::new(),
        clean: a.clean,
        dirty: a.dirty,
        accrued: a.accrued,
        ytm: a.ytm,
        macaulay: r.macaulay,
        modified: r.modified,
        convexity: r.convexity,
        dv01: r.dv01,
        elasticity: a.elasticity,
        error: None,
    })
}

/// Never panics: panics inside pricing are caught and reported as errors.
fn price_with_id(req: &PricingRequest, cal: &Calendar, curve: Option<&Curve>, id: String) -> PricingResult {
    match catch_unwind(AssertUnwindSafe(|| price_one_inner(req, cal, curve))) {
        Ok(Ok(r)) => PricingResult { id, ..r },
        Ok(Err(m)) => fail(id, m),
        Err(_) => fail(id, "internal error: pricing panicked".to_string()),
    }
}

/// Never panics: panics inside pricing are caught and reported as errors.
pub fn price_one(req: &PricingRequest, cal: &Calendar) -> PricingResult {
    price_with_id(req, cal, None, req.bond.id.clone())
}

/// Smallest number of bonds per rayon task: keeps fork/join overhead low on small batches.
const MIN_TASK: usize = 32;

/// Parallel; output order equals input order. (No schedule cache: each bond is priced once.)
pub fn price_batch(reqs: &[PricingRequest], cal: &Calendar) -> Vec<PricingResult> {
    reqs.par_iter().with_min_len(MIN_TASK).map(|r| price_one(r, cal)).collect()
}

/// `price_one` that consumes the request, moving its id into the result instead of copying it.
pub fn price_one_owned(req: PricingRequest, cal: &Calendar) -> PricingResult {
    price_one_owned_with(req, cal, None)
}

/// As `price_one_owned`, with an optional zero curve (needed for `z_spread` quotes).
pub fn price_one_owned_with(mut req: PricingRequest, cal: &Calendar, curve: Option<&Curve>) -> PricingResult {
    // Error messages quote the bond id, so it is moved out only after pricing.
    let res = price_with_id(&req, cal, curve, String::new());
    PricingResult { id: std::mem::take(&mut req.bond.id), ..res }
}

/// Same results as `price_batch`, but consumes the requests so each id is moved, not copied.
pub fn price_batch_owned(reqs: Vec<PricingRequest>, cal: &Calendar) -> Vec<PricingResult> {
    reqs.into_par_iter().with_min_len(MIN_TASK).map(|r| price_one_owned(r, cal)).collect()
}

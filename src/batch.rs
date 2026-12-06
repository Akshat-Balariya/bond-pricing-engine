//! CONTRACT (frozen signatures; owner: agent "cli-batch").
//! Per-row pricing never panics: failures are captured in `PricingResult::error`.
//! Output order == input order (deterministic). Uses rayon `par_iter` for batches.

use crate::calendar::Calendar;
use crate::date::Date;
use crate::pricing;
use crate::schedule::{build_schedule, Bond};
use rayon::prelude::*;
use std::panic::{catch_unwind, AssertUnwindSafe};

#[derive(Clone, Debug)]
pub enum QuoteInput {
    Yield(f64),
    CleanPrice(f64),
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

fn fail(id: &str, msg: String) -> PricingResult {
    PricingResult { id: id.to_string(), error: Some(msg), ..Default::default() }
}

fn price_one_inner(req: &PricingRequest, cal: &Calendar) -> Result<PricingResult, String> {
    let b = &req.bond;
    b.validate().map_err(|e| e.to_string())?;
    if i64::from(req.settle.0).abs() > 100_000_000 || i64::from(b.issue_date.0) - i64::from(req.settle.0) > 400_000 {
        return Err(format!("settle date {} is out of the supported range", req.settle));
    }
    if req.settle >= b.maturity {
        return Err(format!("settle date {} is not before maturity {}", req.settle, b.maturity));
    }
    let sched = build_schedule(b, cal).map_err(|e| e.to_string())?;
    let s = req.settle;
    // A business-day-adjusted final payment (e.g. Preceding) can fall on/before settle even though
    // settle < maturity: nothing is left to price, so report it rather than return a price of 0.
    if sched.flows.last().map_or(true, |f| f.pay_date <= s) {
        return Err(format!("settle date {} is on/after the final payment date", s));
    }
    let (clean, ytm) = match req.input {
        QuoteInput::Yield(y) => {
            if !y.is_finite() || y <= -1.0 {
                return Err(format!("invalid yield {y}"));
            }
            (pricing::clean_price_from_yield(b, &sched, s, y), y)
        }
        QuoteInput::CleanPrice(p) => {
            if !p.is_finite() || p <= 0.0 {
                return Err(format!("invalid clean price {p}"));
            }
            (p, pricing::yield_from_clean_price(b, &sched, s, p).map_err(|e| e.to_string())?)
        }
    };
    let accrued = pricing::accrued_interest(b, &sched, s);
    let dirty = match req.input {
        QuoteInput::Yield(_) => pricing::dirty_price_from_yield(b, &sched, s, ytm),
        QuoteInput::CleanPrice(_) => clean + accrued,
    };
    let r = pricing::risk(b, &sched, s, ytm);
    let elasticity = pricing::price_yield_elasticity(b, &sched, s, ytm);
    let res = PricingResult {
        id: b.id.clone(),
        clean,
        dirty,
        accrued,
        ytm,
        macaulay: r.macaulay,
        modified: r.modified,
        convexity: r.convexity,
        dv01: r.dv01,
        elasticity,
        error: None,
    };
    let all = [clean, dirty, accrued, ytm, r.macaulay, r.modified, r.convexity, r.dv01, elasticity];
    if all.iter().any(|v| !v.is_finite()) {
        return Err("non-finite result".to_string());
    }
    Ok(res)
}

/// Never panics: panics inside pricing are caught and reported as errors.
pub fn price_one(req: &PricingRequest, cal: &Calendar) -> PricingResult {
    match catch_unwind(AssertUnwindSafe(|| price_one_inner(req, cal))) {
        Ok(Ok(r)) => r,
        Ok(Err(m)) => fail(&req.bond.id, m),
        Err(_) => fail(&req.bond.id, "internal error: pricing panicked".to_string()),
    }
}

/// Parallel; output order equals input order. (No schedule cache: each bond is priced once.)
pub fn price_batch(reqs: &[PricingRequest], cal: &Calendar) -> Vec<PricingResult> {
    reqs.par_iter().map(|r| price_one(r, cal)).collect()
}

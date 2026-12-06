//! Investor demand and price elasticity of demand for a bond offering.
//!
//! A demand model maps the offer level (clean price P, equivalently yield y) to the notional Q that
//! investors would buy. Two models:
//! * `Isoelastic`: `Q(P) = Q0 * (P / P0)^eps` with `eps < 0`; `Q0` is the demand at the quoted price `P0`.
//! * `Logistic`: `Q(y) = Qmax / (1 + exp(-a * (y - y_mid) / 0.01))`, demand rising with yield
//!   (`a` = steepness per 100 bp).
//!
//! For every bond the engine's own price/yield relationship is used, so the elasticity combines
//! the demand model with the bond's real convexity: with `dP/dy` from the pricing engine,
//! * price elasticity `eps_P = (P / Q) dQ/dP = (P / Q) (dQ/dy) / (dP/dy)`,
//! * yield semi-elasticity `s = (1 / Q) dQ/dy_bp = (1 / Q)(dQ/dy) * 1e-4` (fractional change in demand per +1 bp),
//! * marginal demand `dQ/dP` (notional per +1.00 clean-price point).
//! Everything is also checked numerically (central finite difference in yield) and by arc elasticity
//! over each yield shock. `clearing` finds the yield at which demand equals the offered size.

use crate::batch::{PricingRequest, QuoteInput};
use crate::calendar::Calendar;
use crate::error::{Error, Result};
use crate::pricing::{analytics, Quote};
use crate::schedule::{build_schedule, Bond, Schedule};
use crate::date::Date;

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum DemandModel {
    Isoelastic { base_demand: f64, elasticity: f64 },
    Logistic { max_demand: f64, midpoint_yield: f64, steepness_per_100bp: f64 },
}

impl DemandModel {
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(Error::InvalidInput(format!("demand model: {m}")));
        match *self {
            DemandModel::Isoelastic { base_demand, elasticity } => {
                if !(base_demand.is_finite() && base_demand > 0.0) {
                    return bad("base demand must be positive");
                }
                if !(elasticity.is_finite() && elasticity < 0.0) {
                    return bad("elasticity must be negative (law of demand)");
                }
            }
            DemandModel::Logistic { max_demand, midpoint_yield, steepness_per_100bp } => {
                if !(max_demand.is_finite() && max_demand > 0.0) {
                    return bad("max demand must be positive");
                }
                if !midpoint_yield.is_finite() {
                    return bad("midpoint yield must be finite");
                }
                if !(steepness_per_100bp.is_finite() && steepness_per_100bp > 0.0) {
                    return bad("steepness must be positive (demand rises with yield)");
                }
            }
        }
        Ok(())
    }
}

/// One evaluated offer level.
#[derive(Copy, Clone, Debug)]
pub struct Level {
    pub yield_: f64,
    pub clean: f64,
    pub dirty: f64,
    /// dP/dy per unit yield (negative): price change for a 1.00 (100%) change in yield.
    pub dp_dy: f64,
}

#[derive(Clone, Debug)]
pub struct ShockResult {
    pub bp: f64,
    pub clean: f64,
    pub demand: f64,
    /// Fractional demand change vs the base (0.01 = +1%).
    pub demand_change: f64,
    /// Midpoint (arc) price elasticity between the base and the shocked level; NaN if undefined.
    pub arc_elasticity: f64,
}

#[derive(Clone, Debug)]
pub struct Clearing {
    pub yield_: f64,
    pub clean: f64,
    pub demand: f64,
    /// Proceeds = demand * dirty price / 100 (in face units).
    pub proceeds: f64,
    pub price_elasticity: f64,
}

#[derive(Clone, Debug)]
pub struct DemandAnalysis {
    pub id: String,
    pub yield_: f64,
    pub clean: f64,
    pub demand: f64,
    pub price_elasticity: f64,
    pub yield_semi_elasticity_per_bp: f64,
    pub dq_dp: f64,
    pub fd_price_elasticity: f64,
    pub fd_abs_error: f64,
    pub shocks: Vec<ShockResult>,
    pub clearing: Option<Clearing>,
}

fn level(bond: &Bond, sched: &Schedule, settle: Date, y: f64) -> Result<Level> {
    let a = analytics(bond, &sched.flows, 0, settle, Quote::Yield(y))?;
    if !a.clean.is_finite() || !a.risk.dv01.is_finite() {
        return Err(Error::NoConvergence(format!("non-finite price at yield {y}")));
    }
    Ok(Level { yield_: y, clean: a.clean, dirty: a.dirty, dp_dy: -a.risk.dv01 / 1e-4 })
}

/// Demand and dQ/dy at a level. `p0` is the base clean price (used by the isoelastic model).
fn demand_at(model: &DemandModel, p0: f64, l: &Level) -> (f64, f64) {
    match *model {
        DemandModel::Isoelastic { base_demand, elasticity } => {
            let q = base_demand * (l.clean / p0).powf(elasticity);
            (q, elasticity * q / l.clean * l.dp_dy)
        }
        DemandModel::Logistic { max_demand, midpoint_yield, steepness_per_100bp } => {
            let a = steepness_per_100bp / 0.01;
            let s = 1.0 / (1.0 + (-a * (l.yield_ - midpoint_yield)).exp());
            let q = max_demand * s;
            (q, q * (1.0 - s) * a)
        }
    }
}

fn price_elasticity(q: f64, dq_dy: f64, l: &Level) -> f64 {
    if q > 0.0 && l.dp_dy != 0.0 { l.clean / q * dq_dy / l.dp_dy } else { f64::NAN }
}

/// Full analysis of one priced bond: base metrics, yield shocks, finite-difference check and
/// (optionally) the clearing level for an offering of `offering` notional.
pub fn analyze(
    req: &PricingRequest,
    cal: &Calendar,
    model: &DemandModel,
    shocks_bp: &[f64],
    bump_bp: f64,
    offering: Option<f64>,
) -> Result<DemandAnalysis> {
    model.validate()?;
    if !(bump_bp.is_finite() && bump_bp > 0.0) {
        return Err(Error::InvalidInput("finite-difference bump must be positive".into()));
    }
    let bond = &req.bond;
    let settle = req.settle;
    let sched = build_schedule(bond, cal)?;
    if settle >= bond.maturity {
        return Err(Error::InvalidBond(format!("{}: settle {} not before maturity", bond.id, settle)));
    }
    let y0 = match req.input {
        QuoteInput::Yield(y) => y,
        QuoteInput::CleanPrice(p) => analytics(bond, &sched.flows, 0, settle, Quote::CleanPrice(p))?.ytm,
        QuoteInput::ZSpread(_) => return Err(Error::InvalidInput("demand analysis needs a yield or clean_price quote".into())),
    };
    let base = level(bond, &sched, settle, y0)?;
    let p0 = base.clean;
    let (q0, dq0) = demand_at(model, p0, &base);
    let eps = price_elasticity(q0, dq0, &base);

    // Central finite difference in yield (price levels are exact, so any gap is demand curvature).
    let h = bump_bp * 1e-4;
    let (up, dn) = (level(bond, &sched, settle, y0 + h)?, level(bond, &sched, settle, y0 - h)?);
    let (qu, qd) = (demand_at(model, p0, &up).0, demand_at(model, p0, &dn).0);
    let fd_slope = (qu - qd) / (up.clean - dn.clean);
    let fd_eps = if q0 > 0.0 { fd_slope * p0 / q0 } else { f64::NAN };

    let mut shocks = Vec::with_capacity(shocks_bp.len());
    for &bp in shocks_bp {
        let l = level(bond, &sched, settle, y0 + bp * 1e-4)?;
        let q1 = demand_at(model, p0, &l).0;
        let arc = ((q1 - q0) / ((q1 + q0) / 2.0)) / ((l.clean - p0) / ((l.clean + p0) / 2.0));
        shocks.push(ShockResult {
            bp,
            clean: l.clean,
            demand: q1,
            demand_change: if q0 > 0.0 { q1 / q0 - 1.0 } else { f64::NAN },
            arc_elasticity: if arc.is_finite() { arc } else { f64::NAN },
        });
    }

    let clearing = match offering {
        Some(size) => clear(bond, &sched, settle, model, p0, size)?,
        None => None,
    };

    Ok(DemandAnalysis {
        id: bond.id.clone(),
        yield_: y0,
        clean: p0,
        demand: q0,
        price_elasticity: eps,
        yield_semi_elasticity_per_bp: if q0 > 0.0 { dq0 / q0 * 1e-4 } else { f64::NAN },
        dq_dp: if base.dp_dy != 0.0 { dq0 / base.dp_dy } else { f64::NAN },
        fd_price_elasticity: fd_eps,
        fd_abs_error: (fd_eps - eps).abs(),
        shocks,
        clearing,
    })
}

/// Yield at which demand equals `size`. Demand rises with yield (falls with price), so bisect.
/// `None` when `size` is outside the demand attainable for yields in [-2%, 100%].
fn clear(bond: &Bond, sched: &Schedule, settle: Date, model: &DemandModel, p0: f64, size: f64) -> Result<Option<Clearing>> {
    if !(size.is_finite() && size > 0.0) {
        return Err(Error::InvalidInput("offering size must be positive".into()));
    }
    let q_at = |y: f64| -> Result<(f64, Level)> {
        let l = level(bond, sched, settle, y)?;
        Ok((demand_at(model, p0, &l).0, l))
    };
    let (mut lo, mut hi) = (-0.02_f64, 1.0_f64);
    if q_at(lo)?.0 > size || q_at(hi)?.0 < size {
        return Ok(None);
    }
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if q_at(mid)?.0 < size { lo = mid } else { hi = mid }
        if hi - lo < 1e-14 {
            break;
        }
    }
    let y = 0.5 * (lo + hi);
    let (q, l) = q_at(y)?;
    let dq = demand_at(model, p0, &l).1;
    Ok(Some(Clearing { yield_: y, clean: l.clean, demand: q, proceeds: q * l.dirty / 100.0, price_elasticity: price_elasticity(q, dq, &l) }))
}

/// Log-log OLS fit of `ln Q = a + eps * ln P` to observed (price, quantity) bids.
#[derive(Copy, Clone, Debug)]
pub struct IsoFit {
    pub elasticity: f64,
    pub intercept: f64,
    pub r_squared: f64,
    pub n: usize,
}

impl IsoFit {
    /// Fitted demand at price `p`.
    pub fn demand_at(&self, p: f64) -> f64 {
        (self.intercept + self.elasticity * p.ln()).exp()
    }
}

pub fn calibrate_isoelastic(bids: &[(f64, f64)]) -> Result<IsoFit> {
    if bids.len() < 2 {
        return Err(Error::InvalidInput("calibration needs at least 2 bids".into()));
    }
    if bids.iter().any(|&(p, q)| !(p.is_finite() && p > 0.0 && q.is_finite() && q > 0.0)) {
        return Err(Error::InvalidInput("bids need positive finite prices and quantities".into()));
    }
    let n = bids.len() as f64;
    let (xs, ys): (Vec<f64>, Vec<f64>) = bids.iter().map(|&(p, q)| (p.ln(), q.ln())).unzip();
    let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
    let sxx: f64 = xs.iter().map(|x| (x - mx) * (x - mx)).sum();
    if sxx < 1e-18 {
        return Err(Error::InvalidInput("all bid prices are equal: elasticity is not identified".into()));
    }
    let sxy: f64 = xs.iter().zip(&ys).map(|(x, y)| (x - mx) * (y - my)).sum();
    let syy: f64 = ys.iter().map(|y| (y - my) * (y - my)).sum();
    let eps = sxy / sxx;
    let r2 = if syy > 0.0 { (sxy * sxy) / (sxx * syy) } else { 1.0 };
    Ok(IsoFit { elasticity: eps, intercept: my - eps * mx, r_squared: r2, n: bids.len() })
}

/// Parses a bids CSV (header `price,quantity`).
pub fn read_bids<R: std::io::Read>(r: R) -> Result<Vec<(f64, f64)>> {
    let mut rdr = csv::ReaderBuilder::new().trim(csv::Trim::All).comment(Some(b'#')).from_reader(r);
    let h = rdr.headers().map_err(|e| Error::InvalidInput(e.to_string()))?.clone();
    let col = |n: &str| h.iter().position(|x| x.eq_ignore_ascii_case(n)).ok_or_else(|| Error::InvalidInput(format!("bids: missing column '{n}'")));
    let (cp, cq) = (col("price")?, col("quantity")?);
    let mut out = Vec::new();
    for rec in rdr.records() {
        let rec = rec.map_err(|e| Error::InvalidInput(e.to_string()))?;
        let num = |i: usize| rec.get(i).unwrap_or("").parse::<f64>().map_err(|e| Error::InvalidInput(format!("bids: {e}")));
        out.push((num(cp)?, num(cq)?));
    }
    Ok(out)
}

/// CSV header for `format_csv` given the shock list.
pub fn csv_header(shocks_bp: &[f64]) -> String {
    let mut h = String::from(
        "id,clean,ytm,demand,price_elasticity,yield_semi_elasticity_per_bp,dq_dp,fd_price_elasticity,fd_abs_error,\
clearing_ytm,clearing_clean,clearing_demand,proceeds,clearing_price_elasticity",
    );
    for s in shocks_bp {
        h.push_str(&format!(",demand_change_{s}bp,arc_elasticity_{s}bp"));
    }
    h.push_str(",error\n");
    h
}

fn num(v: f64) -> String {
    if v.is_finite() { format!("{v:.10}") } else { String::new() }
}

/// One CSV row (with trailing newline); an error row has only the id and the message.
pub fn format_csv(id: &str, shocks_bp: &[f64], r: &std::result::Result<DemandAnalysis, String>) -> String {
    let cols = 14 + 2 * shocks_bp.len();
    match r {
        Err(m) => format!("{id}{}, \"{}\"\n", ",".repeat(cols - 1), m.replace('"', "'")),
        Ok(a) => {
            let mut s = format!(
                "{},{},{},{},{},{},{},{},{}",
                a.id, num(a.clean), num(a.yield_), num(a.demand), num(a.price_elasticity),
                num(a.yield_semi_elasticity_per_bp), num(a.dq_dp), num(a.fd_price_elasticity), num(a.fd_abs_error)
            );
            match &a.clearing {
                Some(c) => s.push_str(&format!(",{},{},{},{},{}", num(c.yield_), num(c.clean), num(c.demand), num(c.proceeds), num(c.price_elasticity))),
                None => s.push_str(",,,,,"),
            }
            for k in &a.shocks {
                s.push_str(&format!(",{},{}", num(k.demand_change), num(k.arc_elasticity)));
            }
            s.push_str(",\n");
            s
        }
    }
}

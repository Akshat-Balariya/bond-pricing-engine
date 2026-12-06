//! Market-data input: a zero curve and z-spread pricing against it.
//!
//! Curve file (CSV, header `tenor_years,zero_rate`): continuously compounded zero rates (decimals)
//! at strictly increasing positive tenors. Between nodes `ln DF` is linear in time (log-linear
//! discount factors); before the first node the first zero rate is held flat, after the last node
//! the last zero rate is held flat. Time is measured from the settlement date with ACT/365F.
//!
//! A cash flow at time t is discounted at `DF(t) * exp(-z t)` where `z` is the z-spread
//! (decimal, continuously compounded). `z = 0` gives the curve ("fair") value of the bond.

use crate::date::Date;
use crate::error::{Error, Result};
use crate::schedule::{Bond, CashFlow};
use std::io::Read;

#[derive(Clone, Debug)]
pub struct Curve {
    t: Vec<f64>,
    ln_df: Vec<f64>,
    first_rate: f64,
    last_rate: f64,
}

impl Curve {
    /// `points` = (tenor in years, continuously compounded zero rate).
    pub fn new(points: &[(f64, f64)]) -> Result<Curve> {
        let bad = |m: String| Err(Error::InvalidInput(format!("curve: {m}")));
        if points.is_empty() {
            return bad("needs at least one point".into());
        }
        let mut prev = 0.0;
        for &(t, r) in points {
            if !t.is_finite() || !r.is_finite() || t <= prev {
                return bad(format!("tenors must be finite and strictly increasing from > 0 (got {t}, rate {r})"));
            }
            if r <= -1.0 || r > 10.0 {
                return bad(format!("zero rate {r} out of range (-1, 10]"));
            }
            prev = t;
        }
        Ok(Curve {
            t: points.iter().map(|p| p.0).collect(),
            ln_df: points.iter().map(|&(t, r)| -r * t).collect(),
            first_rate: points[0].1,
            last_rate: points[points.len() - 1].1,
        })
    }

    pub fn parse_csv<R: Read>(r: R) -> Result<Curve> {
        let mut rdr = csv::ReaderBuilder::new().trim(csv::Trim::All).comment(Some(b'#')).from_reader(r);
        let h = rdr.headers().map_err(|e| Error::InvalidInput(e.to_string()))?.clone();
        let col = |n: &str| {
            h.iter().position(|x| x.eq_ignore_ascii_case(n)).ok_or_else(|| Error::InvalidInput(format!("curve: missing column '{n}'")))
        };
        let (ct, cr) = (col("tenor_years")?, col("zero_rate")?);
        let mut pts = Vec::new();
        for rec in rdr.records() {
            let rec = rec.map_err(|e| Error::InvalidInput(e.to_string()))?;
            let num = |i: usize| rec.get(i).unwrap_or("").parse::<f64>().map_err(|e| Error::InvalidInput(format!("curve: {e}")));
            pts.push((num(ct)?, num(cr)?));
        }
        Curve::new(&pts)
    }

    /// `ln DF(t)`; 0 for t <= 0.
    pub fn ln_df(&self, t: f64) -> f64 {
        if t <= 0.0 {
            return 0.0;
        }
        let n = self.t.len();
        if t <= self.t[0] {
            return -self.first_rate * t;
        }
        if t >= self.t[n - 1] {
            return -self.last_rate * t;
        }
        let i = self.t.partition_point(|&x| x <= t); // t[i-1] <= t < t[i]
        let (t0, t1) = (self.t[i - 1], self.t[i]);
        let w = (t - t0) / (t1 - t0);
        self.ln_df[i - 1] + w * (self.ln_df[i] - self.ln_df[i - 1])
    }

    pub fn discount_factor(&self, t: f64) -> f64 {
        self.ln_df(t).exp()
    }

    /// Continuously compounded zero rate at `t`.
    pub fn zero_rate(&self, t: f64) -> f64 {
        if t <= 0.0 { self.first_rate } else { -self.ln_df(t) / t }
    }
}

/// Dirty price per 100 face of the flows after `settle`, discounted on `curve` plus z-spread `z`.
pub fn dirty_from_zspread(bond: &Bond, flows: &[CashFlow], settle: Date, curve: &Curve, z: f64) -> f64 {
    let first = flows.partition_point(|c| c.pay_date <= settle);
    let mut s = 0.0;
    for c in &flows[first..] {
        let t = f64::from(settle.days_until(c.pay_date)) / 365.0;
        s += (c.coupon + c.principal) * (curve.ln_df(t) - z * t).exp();
    }
    s * 100.0 / bond.face
}

/// z-spread whose curve price equals `dirty`. Price is strictly decreasing in z: bisection.
pub fn zspread_from_dirty(bond: &Bond, flows: &[CashFlow], settle: Date, curve: &Curve, dirty: f64) -> Result<f64> {
    if !(dirty > 0.0) || !dirty.is_finite() {
        return Err(Error::NoConvergence("price <= 0 is unattainable".into()));
    }
    let f = |z: f64| dirty_from_zspread(bond, flows, settle, curve, z) - dirty;
    let (mut lo, mut hi) = (-0.5_f64, 5.0_f64);
    if f(lo) < 0.0 || f(hi) > 0.0 {
        return Err(Error::NoConvergence("z-spread outside [-50%, 500%]".into()));
    }
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if f(mid) > 0.0 { lo = mid } else { hi = mid }
        if hi - lo < 1e-14 {
            break;
        }
    }
    Ok(0.5 * (lo + hi))
}

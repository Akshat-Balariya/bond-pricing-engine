//! CONTRACT (frozen signatures; owner: agent "schedule").
//! Bond definition + cash-flow schedule generation.
//! Rules: coupon dates are generated BACKWARD from maturity (end-of-month rule applies if maturity
//! is month-end and the issue/first-coupon anchor does not sit on a fixed-day grid, see
//! `eom_rule`), step = 12/freq months. If the first period is shorter than regular, it is a short
//! front stub (coupon pro-rated by day-count fraction). `first_coupon`, if given, overrides the
//! first coupon date (long/short front stub). Pay dates are business-day adjusted via the calendar
//! and `bdc`; accrual periods stay UNADJUSTED. Zero-coupon: single flow at maturity.
//! Amortization: `amortization` lists (date, fraction of ORIGINAL face repaid); the remainder is
//! repaid at maturity. Coupons accrue on outstanding notional. Fractions must sum to < 1.

use crate::calendar::{BusinessDayConv, Calendar};
use crate::date::Date;
use crate::daycount::DayCount;
use crate::date::days_in_month;
use crate::daycount::{year_fraction, year_fraction_icma};
use crate::error::{Error, Result};

#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash)]
pub enum Frequency {
    /// Single payment at maturity (zero-coupon / discount instruments).
    AtMaturity,
    Annual,
    SemiAnnual,
    Quarterly,
    Monthly,
}

impl Frequency {
    /// 0 for AtMaturity, else 1/2/4/12.
    pub fn per_year(self) -> u32 {
        match self {
            Frequency::AtMaturity => 0,
            Frequency::Annual => 1,
            Frequency::SemiAnnual => 2,
            Frequency::Quarterly => 4,
            Frequency::Monthly => 12,
        }
    }
    /// Case-insensitive parse of common frequency spellings.
    pub fn parse(s: &str) -> Option<Frequency> {
        match s.trim().to_ascii_lowercase().as_str() {
            "annual" | "1" | "a" | "yearly" => Some(Frequency::Annual),
            "semi" | "semiannual" | "semi-annual" | "semi_annual" | "2" | "s" => {
                Some(Frequency::SemiAnnual)
            }
            "quarterly" | "4" | "q" => Some(Frequency::Quarterly),
            "monthly" | "12" | "m" => Some(Frequency::Monthly),
            "zero" | "at_maturity" | "maturity" | "0" => Some(Frequency::AtMaturity),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Bond {
    pub id: String,
    pub face: f64,
    /// Annual coupon rate as decimal (0.075 = 7.5%).
    pub coupon_rate: f64,
    pub issue_date: Date,
    pub maturity: Date,
    pub freq: Frequency,
    pub day_count: DayCount,
    pub bdc: BusinessDayConv,
    pub first_coupon: Option<Date>,
    pub amortization: Vec<(Date, f64)>,
}

impl Bond {
    /// Validate: face>0, coupon>=0, issue<maturity, amortization dates strictly inside
    /// (issue, maturity) and strictly increasing, fractions each in (0,1) with sum < 1,
    /// `first_coupon` (if any) strictly inside (issue, maturity).
    ///
    /// Choice: `Frequency::AtMaturity` requires `coupon_rate == 0`, no `first_coupon`, and no
    /// amortization (coupon is NOT silently ignored).
    pub fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(Error::InvalidBond(format!("{}: {}", self.id, m)));
        if !(self.face.is_finite() && self.face > 0.0) {
            return bad(format!("face must be positive and finite, got {}", self.face));
        }
        if !(self.coupon_rate.is_finite() && self.coupon_rate >= 0.0) {
            return bad(format!("coupon_rate must be >= 0 and finite, got {}", self.coupon_rate));
        }
        // Sanity bounds so absurd dates cannot overflow date arithmetic or ask for a schedule with
        // billions of periods (DoS): |epoch day| <= 1e8 (~ year 275,000) and term <= 1000 years.
        const MAX_DAY: i64 = 100_000_000;
        const MAX_TERM_DAYS: i64 = 365_250;
        let (i, m) = (i64::from(self.issue_date.0), i64::from(self.maturity.0));
        if i.abs() > MAX_DAY || m.abs() > MAX_DAY {
            return bad("issue/maturity date out of supported range".to_string());
        }
        if m - i > MAX_TERM_DAYS {
            return bad(format!("term of {} days exceeds the supported maximum of {MAX_TERM_DAYS}", m - i));
        }
        if self.issue_date >= self.maturity {
            return bad(format!(
                "issue date {} must be before maturity {}",
                self.issue_date, self.maturity
            ));
        }
        if self.freq == Frequency::AtMaturity {
            if self.coupon_rate != 0.0 {
                return bad("at-maturity (zero) bond must have coupon_rate 0".to_string());
            }
            if self.first_coupon.is_some() {
                return bad("at-maturity bond cannot have a first_coupon date".to_string());
            }
            if !self.amortization.is_empty() {
                return bad("at-maturity bond cannot amortize".to_string());
            }
        }
        if let Some(fc) = self.first_coupon {
            if fc <= self.issue_date || fc >= self.maturity {
                return bad(format!(
                    "first_coupon {} must be strictly between issue {} and maturity {}",
                    fc, self.issue_date, self.maturity
                ));
            }
        }
        let mut total = 0.0;
        let mut prev = self.issue_date;
        for &(d, f) in &self.amortization {
            if d <= prev {
                return bad(format!(
                    "amortization date {} must be after {} (dates sorted, unique, after issue)",
                    d, prev
                ));
            }
            if d >= self.maturity {
                return bad(format!("amortization date {} must be before maturity {}", d, self.maturity));
            }
            if !(f.is_finite() && f > 0.0 && f < 1.0) {
                return bad(format!("amortization fraction {} on {} must be in (0,1)", f, d));
            }
            total += f;
            prev = d;
        }
        if total >= 1.0 - 1e-12 {
            return bad(format!("amortization fractions sum to {} which must be < 1", total));
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct CashFlow {
    /// Business-day-adjusted payment date.
    pub pay_date: Date,
    /// Unadjusted accrual period [period_start, period_end).
    pub period_start: Date,
    pub period_end: Date,
    /// Regular (unadjusted) schedule date that starts the regular reference period (for ICMA); equals period_start unless stub.
    pub ref_start: Date,
    pub ref_end: Date,
    /// Notional outstanding during the period (absolute currency units, face-based).
    pub notional: f64,
    pub coupon: f64,
    pub principal: f64,
}

#[derive(Clone, Debug)]
pub struct Schedule {
    pub flows: Vec<CashFlow>,
}

/// End-of-month rule decision (see `build_schedule` docs).
///
/// The rule only matters when maturity is the last day of a month with fewer than 31 days
/// (Feb 28/29, Apr/Jun/Sep/Nov 30): for day-31 maturities, month clamping already yields month
/// ends. It is applied iff maturity is a month end AND the schedule anchor (`first_coupon`, else
/// `issue_date`) does not contradict it:
/// * anchor is a month end                          -> EOM (e.g. 2024-08-31 -> 2027-02-28)
/// * anchor lies on the fixed-day grid `maturity - k*step months` but is not a month end
///                                                  -> NO EOM (e.g. 28th-of-month bonds issued
///   2024-02-28 maturing 2034-02-28, or Oct 30 / Apr 30 bonds): avoids spurious 1-day stubs
/// * anchor on neither grid (a genuine front stub)  -> EOM (market default for month-end
///   maturities, ICMA/ISDA/Bloomberg EOM convention).
pub(crate) fn eom_rule(bond: &Bond) -> bool {
    let mat = bond.maturity;
    let py = bond.freq.per_year();
    if py == 0 || !mat.is_end_of_month() {
        return false;
    }
    let anchor = bond.first_coupon.unwrap_or(bond.issue_date);
    if anchor.is_end_of_month() {
        return true;
    }
    let step = (12 / py) as i64;
    let (ay, am, _) = anchor.ymd();
    let (my, mm, _) = mat.ymd();
    let months = (i64::from(my) * 12 + i64::from(mm)) - (i64::from(ay) * 12 + i64::from(am));
    let on_fixed_grid = months >= 0 && months % step == 0 && mat.add_months(-(months as i32)) == anchor;
    !on_fixed_grid
}

/// Quasi-coupon date `j` regular periods before the end of accrual period `i` of an `n`-period
/// schedule (`j = 0` returns `period_end`). Identical construction to `build_schedule`: periods
/// ending on the maturity grid use the grid; an off-grid `first_coupon` walks back from itself.
pub(crate) fn quasi_date(bond: &Bond, n: usize, i: usize, period_end: Date, j: i32) -> Date {
    let step = (12 / bond.freq.per_year().max(1)) as i32;
    let eom = eom_rule(bond);
    let k = (n - 1 - i) as i32;
    if i > 0 || grid(bond.maturity, eom, step, k) == period_end {
        grid(bond.maturity, eom, step, k + j)
    } else {
        off_grid_back(period_end, step, j)
    }
}

#[inline]
fn off_grid_back(end: Date, step: i32, j: i32) -> Date {
    let d = end.add_months(-(j * step));
    if end.is_end_of_month() {
        let (y, m, _) = d.ymd();
        Date::from_ymd(y, m, days_in_month(y, m)).unwrap_or(d)
    } else {
        d
    }
}

/// Regular grid date `k` periods before maturity (k = 0 is maturity). Under the end-of-month
/// rule every grid date snaps to the end of its month; otherwise dates clamp to the month length.
#[inline]
fn grid(mat: Date, eom: bool, step: i32, k: i32) -> Date {
    let d = mat.add_months(-(k * step));
    if eom {
        let (y, m, _) = d.ymd();
        Date::from_ymd(y, m, days_in_month(y, m)).unwrap_or(d)
    } else {
        d
    }
}

/// Builds the cash-flow schedule.
///
/// Rules and choices:
/// * Dates run backward from maturity (`step = 12/freq` months, end-of-month rule per
///   `eom_rule`: month-end maturity, unless the anchor is a non-month-end fixed-day grid date). With no `first_coupon` the first period is the short stub `[issue, first grid
///   date after issue]`. With `first_coupon = fc`, grid dates `<= fc` are dropped and `fc` is the
///   first coupon date (long stub if grid dates were dropped, otherwise short/irregular).
/// * Accrual fraction: ACT/ACT ICMA and 30/360 (US and E) use quasi-periods walked back from the
///   period end, so regular periods give exactly `1/freq`; a long first period sums its
///   quasi-period fractions. Other conventions use `year_fraction(dc, start, end)`.
/// * `ref_start`/`ref_end` is the regular (quasi) period containing `period_start`
///   (equal to the period itself for regular periods).
/// * Amortization dates must coincide with schedule period-end dates (otherwise InvalidBond);
///   principal = fraction of ORIGINAL face, remainder at maturity. Coupon = outstanding * rate * frac.
/// * Zero-coupon (`AtMaturity`): single flow at maturity with coupon 0.
pub fn build_schedule(bond: &Bond, cal: &Calendar) -> Result<Schedule> {
    bond.validate()?;
    let mat = bond.maturity;
    let issue = bond.issue_date;

    if bond.freq == Frequency::AtMaturity {
        return Ok(Schedule {
            flows: vec![CashFlow {
                pay_date: cal.adjust(mat, bond.bdc),
                period_start: issue,
                period_end: mat,
                ref_start: issue,
                ref_end: mat,
                notional: bond.face,
                coupon: 0.0,
                principal: bond.face,
            }],
        });
    }

    let fpy = bond.freq.per_year();
    let step = (12 / fpy) as i32;
    let eom = eom_rule(bond);
    let g = |k: i32| grid(mat, eom, step, k);

    // Period end dates, built descending then reversed.
    let months = (issue.days_until(mat) / 28 + 2) as usize;
    let mut ends: Vec<Date> = Vec::with_capacity(months / step as usize + 2);
    ends.push(mat);
    let lower = bond.first_coupon.unwrap_or(issue);
    let mut k = 1;
    loop {
        let d = g(k);
        if d <= lower {
            break;
        }
        ends.push(d);
        k += 1;
    }
    if let Some(fc) = bond.first_coupon {
        ends.push(fc);
    }
    ends.reverse();

    let n = ends.len();
    let mut flows: Vec<CashFlow> = Vec::with_capacity(n);
    let mut outstanding = bond.face;
    let mut amort = bond.amortization.iter().peekable();
    let mut start = issue;

    for (i, &end) in ends.iter().enumerate() {
        // Quasi-period back-grid anchored at the period end.
        // Same rule as `quasi_date` (kept in sync so pricing walks identical quasi-periods):
        // every period end is grid point n-1-i, except an off-grid `first_coupon`.
        let kk = (n - 1 - i) as i32;
        let on_grid = i > 0 || g(kk) == end;
        let back = |j: i32| -> Date {
            if on_grid {
                g(kk + j)
            } else {
                off_grid_back(end, step, j)
            }
        };

        let use_walk = matches!(
            bond.day_count,
            DayCount::ActActICMA | DayCount::Thirty360US | DayCount::Thirty360E
        );
        let mut frac_icma = 0.0;
        let mut quasi = 0usize;
        let ref_s;
        let ref_e;
        {
            let mut rs: Date;
            let mut re: Date;
            let mut seg_end = end;
            let mut j = 0;
            loop {
                let qs = back(j + 1);
                let qe = back(j);
                let seg_start = if start > qs { start } else { qs };
                if use_walk && bond.day_count == DayCount::ActActICMA {
                    frac_icma += year_fraction_icma(seg_start, seg_end, qs, qe, fpy);
                }
                quasi += 1;
                rs = qs;
                re = qe;
                if qs <= start {
                    break;
                }
                seg_end = qs;
                j += 1;
            }
            ref_s = rs;
            ref_e = re;
        }
        let regular = quasi == 1 && ref_s == start && ref_e == end;
        let frac = match bond.day_count {
            DayCount::ActActICMA => frac_icma,
            DayCount::Thirty360US | DayCount::Thirty360E if regular => 1.0 / fpy as f64,
            dc => year_fraction(dc, start, end),
        };

        let coupon = outstanding * bond.coupon_rate * frac;
        let notional = outstanding;
        let principal = if i + 1 == n {
            // Any amortization date must already have been consumed by earlier periods.
            outstanding
        } else {
            let mut p = 0.0;
            while let Some(&&(ad, f)) = amort.peek() {
                if ad == end {
                    p += f * bond.face;
                    amort.next();
                } else {
                    break;
                }
            }
            p
        };
        // Amortization dates passed over without matching a period end are invalid.
        if let Some(&&(ad, _)) = amort.peek() {
            if ad <= end && i + 1 != n {
                return Err(Error::InvalidBond(format!(
                    "{}: amortization date {} is not a coupon date of the schedule",
                    bond.id, ad
                )));
            }
        }
        flows.push(CashFlow {
            pay_date: cal.adjust(end, bond.bdc),
            period_start: start,
            period_end: end,
            ref_start: ref_s,
            ref_end: ref_e,
            notional,
            coupon,
            principal,
        });
        outstanding -= principal;
        start = end;
    }
    if amort.peek().is_some() {
        let &&(ad, _) = amort.peek().unwrap();
        return Err(Error::InvalidBond(format!(
            "{}: amortization date {} is not a coupon date of the schedule",
            bond.id, ad
        )));
    }
    Ok(Schedule { flows })
}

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
use crate::date::{days_in_month, is_leap_year};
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
    /// Compares ASCII-case-insensitively in place (no allocation per call).
    pub fn parse(s: &str) -> Option<Frequency> {
        const NAMES: [(&str, Frequency); 20] = [
            ("annual", Frequency::Annual),
            ("1", Frequency::Annual),
            ("a", Frequency::Annual),
            ("yearly", Frequency::Annual),
            ("semi", Frequency::SemiAnnual),
            ("semiannual", Frequency::SemiAnnual),
            ("semi-annual", Frequency::SemiAnnual),
            ("semi_annual", Frequency::SemiAnnual),
            ("2", Frequency::SemiAnnual),
            ("s", Frequency::SemiAnnual),
            ("quarterly", Frequency::Quarterly),
            ("4", Frequency::Quarterly),
            ("q", Frequency::Quarterly),
            ("monthly", Frequency::Monthly),
            ("12", Frequency::Monthly),
            ("m", Frequency::Monthly),
            ("zero", Frequency::AtMaturity),
            ("at_maturity", Frequency::AtMaturity),
            ("maturity", Frequency::AtMaturity),
            ("0", Frequency::AtMaturity),
        ];
        let t = s.trim();
        NAMES.iter().find(|(n, _)| t.eq_ignore_ascii_case(n)).map(|&(_, f)| f)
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

/// Regular coupon grid anchored at maturity, kept in month space so that stepping `k` periods back
/// costs one civil->days conversion (no days->civil round trip per date).
#[derive(Copy, Clone, Debug)]
pub(crate) struct Grid {
    /// Maturity as a month index (year * 12 + month - 1).
    tm: i64,
    /// Maturity day of month.
    md: u32,
    eom: bool,
    step: i64,
}

impl Grid {
    pub(crate) fn new(bond: &Bond) -> Grid {
        let (y, m, d) = bond.maturity.ymd();
        Grid {
            tm: i64::from(y) * 12 + i64::from(m) - 1,
            md: d,
            eom: eom_rule(bond),
            step: i64::from(12 / bond.freq.per_year().max(1)),
        }
    }

    /// Grid date `k` periods before maturity (k = 0 is maturity). Under the end-of-month rule every
    /// grid date is the end of its month; otherwise the maturity day clamps to the month length.
    /// Identical to `maturity.add_months(-k * step)` followed by the end-of-month snap.
    #[inline]
    pub(crate) fn at(&self, k: i32) -> Date {
        let t = self.tm - i64::from(k) * self.step;
        let y = t.div_euclid(12) as i32;
        let m = t.rem_euclid(12) as u32 + 1;
        let dim = days_in_month(y, m);
        Date::from_civil(y, m, if self.eom { dim } else { self.md.min(dim) })
    }

    #[inline]
    fn month_index(d: Date) -> i64 {
        let (y, m, _) = d.ymd();
        i64::from(y) * 12 + i64::from(m) - 1
    }
}

/// Days before the first of each month in a non-leap year.
const CUM_DAYS: [i32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];

/// Walks the maturity grid forward (k decreasing) one period at a time with no division per
/// date: it keeps the year, month, leap flag and the day number of Jan 1 of the current year.
/// Every date equals `Grid::at(k)` exactly.
struct GridCursor {
    y: i32,
    m: u32,
    leap: bool,
    /// Day number of `y`-01-01.
    jan1: i32,
    md: u32,
    eom: bool,
    step: u32,
}

impl GridCursor {
    fn new(gr: &Grid, k: i32) -> GridCursor {
        let t = gr.tm - i64::from(k) * gr.step;
        let y = t.div_euclid(12) as i32;
        GridCursor {
            y,
            m: t.rem_euclid(12) as u32 + 1,
            leap: is_leap_year(y),
            jan1: Date::from_civil(y, 1, 1).0,
            md: gr.md,
            eom: gr.eom,
            step: gr.step as u32,
        }
    }

    /// (grid date, day number of the first day of the following month).
    #[inline]
    fn current(&self) -> (Date, i32) {
        let feb = i32::from(self.leap && self.m > 2);
        let dim = if self.m == 2 { 28 + u32::from(self.leap) } else { days_in_month(2001, self.m) };
        let d = if self.eom { dim } else { self.md.min(dim) };
        let first = self.jan1 + CUM_DAYS[(self.m - 1) as usize] + feb;
        (Date(first + d as i32 - 1), first + dim as i32)
    }

    #[inline]
    fn advance(&mut self) {
        self.m += self.step;
        if self.m > 12 {
            self.m -= 12;
            self.jan1 += if self.leap { 366 } else { 365 };
            self.y += 1;
            self.leap = is_leap_year(self.y);
        }
    }
}

/// ACT/ACT ISDA year fraction for `d1 <= d2` whose years (`y1`, `y2`, at most one apart) and
/// the day number of Jan 1 of `y2` are already known. Same arithmetic, in the same order, as
/// `year_fraction(ActActISDA, d1, d2)`.
#[inline]
fn isda_known_years(d1: Date, y1: i32, d2: Date, y2: i32, jan1_y2: i32) -> f64 {
    let len = |y: i32| if is_leap_year(y) { 366.0 } else { 365.0 };
    if y1 == y2 {
        return f64::from(d1.days_until(d2)) / len(y1);
    }
    let jan1 = Date(jan1_y2);
    f64::from(d1.days_until(jan1)) / len(y1) + f64::from(y2 - y1 - 1) + f64::from(jan1.days_until(d2)) / len(y2)
}

/// Quasi-coupon date `j` regular periods before the end of accrual period `i` of an `n`-period
/// schedule (`j = 0` returns `period_end`). Identical construction to `build_schedule`: periods
/// ending on the maturity grid use the grid; an off-grid `first_coupon` walks back from itself.
pub(crate) fn quasi_date(bond: &Bond, grid: &Grid, n: usize, i: usize, period_end: Date, j: i32) -> Date {
    let step = (12 / bond.freq.per_year().max(1)) as i32;
    let k = (n - 1 - i) as i32;
    if i > 0 || grid.at(k) == period_end {
        grid.at(k + j)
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
    Ok(build_validated(bond, cal, None)?.0)
}

/// `build_schedule` for an already validated bond. With `settle = Some(s)`, the leading flows that
/// are fully settled (`period_end <= s` and `pay_date <= s`) are not materialized; the number
/// skipped is returned so pricing can map indices back onto the full schedule (`i + skipped`).
/// Every validation error (amortization dates off the schedule) is still detected.
pub(crate) fn build_validated(bond: &Bond, cal: &Calendar, settle: Option<Date>) -> Result<(Schedule, usize)> {
    let mat = bond.maturity;
    let issue = bond.issue_date;

    if bond.freq == Frequency::AtMaturity {
        let flows = vec![CashFlow {
            pay_date: cal.adjust(mat, bond.bdc),
            period_start: issue,
            period_end: mat,
            ref_start: issue,
            ref_end: mat,
            notional: bond.face,
            coupon: 0.0,
            principal: bond.face,
        }];
        return Ok((Schedule { flows }, 0));
    }

    let fpy = bond.freq.per_year();
    let step = (12 / fpy) as i32;
    let gr = Grid::new(bond);
    let g = |k: i32| gr.at(k);

    // kb = smallest k >= 1 with g(k) <= lower; period ends are then [fc?] g(kb-1), ..., g(0).
    // Start from the month-count estimate (g(k) never falls in a month before `lower` for
    // k <= estimate) and adjust; the grid is strictly decreasing in k.
    let lower = bond.first_coupon.unwrap_or(issue);
    let mut kb = ((gr.tm - Grid::month_index(lower)) / gr.step).max(1) as i32;
    while g(kb) > lower {
        kb += 1;
    }
    while kb > 1 && g(kb - 1) <= lower {
        kb -= 1;
    }
    let g_break = g(kb);
    let fc = bond.first_coupon;
    let n = kb as usize + usize::from(fc.is_some());
    // Period i >= i0 ends on grid point n-1-i, produced in order by the cursor.
    let i0 = usize::from(fc.is_some());
    let mut cur = GridCursor::new(&gr, (n - 1 - i0) as i32);
    // Year and Jan-1 day number of the previous period end when it came from the cursor.
    let mut prev_grid: Option<(i32, i32)> = None;

    let mut flows: Vec<CashFlow> = Vec::with_capacity(n);
    let mut skipped = 0usize;
    let mut outstanding = bond.face;
    let mut amort = bond.amortization.iter().peekable();
    let mut start = issue;

    for i in 0..n {
        let (end, next_month, end_year) = match fc {
            Some(d) if i == 0 => (d, 0, None),
            _ => {
                let (d, nm) = cur.current();
                debug_assert_eq!(d, g((n - 1 - i) as i32));
                (d, nm, Some((cur.y, cur.jan1)))
            }
        };
        let pay_date = match (bond.bdc, end_year) {
            (BusinessDayConv::ModifiedFollowing, Some(_)) => cal.modified_following_before(end, Date(next_month)),
            _ => cal.adjust(end, bond.bdc),
        };
        debug_assert_eq!(pay_date, cal.adjust(end, bond.bdc));
        // Fully settled leading flow: only its principal (outstanding notional) matters later.
        let skip = flows.is_empty() && settle.is_some_and(|s| end <= s && pay_date <= s);

        let quantlib = crate::pricing::yield_convention() == crate::pricing::YieldConvention::QuantLib;
        let mut coupon = 0.0;
        let mut ref_s = start;
        let mut ref_e = end;
        if !skip {
            let mut frac_icma = 0.0;
            let regular;
            if i == 0 {
                // First period: may be a long or off-grid stub, so walk its quasi-periods.
                // Same rule as `quasi_date`: every period end is grid point n-1-i, except an
                // off-grid `first_coupon`.
                let kk = (n - 1) as i32;
                let on_grid = g(kk) == end;
                let back = |j: i32| -> Date {
                    if on_grid {
                        g(kk + j)
                    } else {
                        off_grid_back(end, step, j)
                    }
                };
                let mut quasi = 0usize;
                let mut seg_end = end;
                let mut j = 0;
                loop {
                    let qs = back(j + 1);
                    let qe = back(j);
                    let seg_start = if start > qs { start } else { qs };
                    if bond.day_count == DayCount::ActActICMA {
                        frac_icma += year_fraction_icma(seg_start, seg_end, qs, qe, fpy);
                    }
                    quasi += 1;
                    ref_s = qs;
                    ref_e = qe;
                    if qs <= start {
                        break;
                    }
                    seg_end = qs;
                    j += 1;
                }
                regular = quasi == 1 && ref_s == start && ref_e == end;
            } else {
                // Later periods end on grid point n-1-i and their quasi start is grid point n-i,
                // which is the previous period end, except right after an off-grid
                // `first_coupon` (then it is `g_break <= fc`). One quasi-period, no walk.
                let qs = if i == 1 && fc.is_some() { g_break } else { start };
                if bond.day_count == DayCount::ActActICMA {
                    frac_icma += year_fraction_icma(start, end, qs, end, fpy);
                }
                ref_s = qs;
                regular = qs == start;
            }
            let frac = match bond.day_count {
                DayCount::ActActICMA => frac_icma,
                DayCount::Thirty360US | DayCount::Thirty360E if regular && !quantlib => 1.0 / fpy as f64,
                DayCount::ActActISDA => match (prev_grid, end_year) {
                    (Some((y1, _)), Some((y2, jan1_y2))) => {
                        let f = isda_known_years(start, y1, end, y2, jan1_y2);
                        debug_assert_eq!(f.to_bits(), year_fraction(DayCount::ActActISDA, start, end).to_bits());
                        f
                    }
                    _ => year_fraction(DayCount::ActActISDA, start, end),
                },
                dc => year_fraction(dc, start, end),
            };
            coupon = outstanding * bond.coupon_rate * frac;
        }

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
        if skip {
            skipped += 1;
        } else {
            flows.push(CashFlow {
                pay_date,
                period_start: start,
                period_end: end,
                ref_start: ref_s,
                ref_end: ref_e,
                notional,
                coupon,
                principal,
            });
        }
        outstanding -= principal;
        start = end;
        prev_grid = end_year;
        if end_year.is_some() {
            cur.advance();
        }
    }
    if let Some(&&(ad, _)) = amort.peek() {
        return Err(Error::InvalidBond(format!(
            "{}: amortization date {} is not a coupon date of the schedule",
            bond.id, ad
        )));
    }
    Ok((Schedule { flows }, skipped))
}

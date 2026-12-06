//! CONTRACT (owner: agent "cli-batch"). CSV in/out for the CLI.
//! Input columns: id,face,coupon_rate,issue_date,maturity_date,frequency,day_count,bdc,settle_date,
//! quote_type(yield|clean_price),quote_value[,first_coupon][,amortization as "date:frac;date:frac"].
//! Holidays file: one YYYY-MM-DD per line (optional).

use crate::batch::{PricingRequest, PricingResult};
use crate::calendar::Calendar;
use crate::batch::QuoteInput;
use crate::calendar::BusinessDayConv;
use crate::date::Date;
use crate::daycount::DayCount;
use crate::error::{Error, Result};
use crate::schedule::{Bond, Frequency};
use std::collections::HashMap;
use std::io::{Read, Write};

const REQUIRED: [&str; 11] = [
    "id", "face", "coupon_rate", "issue_date", "maturity_date", "frequency", "day_count", "bdc", "settle_date",
    "quote_type", "quote_value",
];

fn io_err<E: std::fmt::Display>(e: E) -> Error {
    Error::Io(e.to_string())
}

fn parse_f64(name: &str, v: &str) -> Result<f64> {
    let x: f64 = v.parse().map_err(|_| Error::InvalidInput(format!("{name}: cannot parse '{v}' as number")))?;
    if x.is_finite() {
        Ok(x)
    } else {
        Err(Error::InvalidInput(format!("{name}: non-finite value '{v}'")))
    }
}

fn parse_date(name: &str, v: &str) -> Result<Date> {
    Date::parse(v).ok_or_else(|| Error::InvalidDate(format!("{name}: '{v}' (expected YYYY-MM-DD)")))
}

fn parse_amortization(v: &str) -> Result<Vec<(Date, f64)>> {
    let mut out = Vec::new();
    for part in v.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (d, f) = part
            .split_once(':')
            .ok_or_else(|| Error::InvalidInput(format!("amortization: '{part}' (expected date:fraction)")))?;
        out.push((parse_date("amortization", d.trim())?, parse_f64("amortization", f.trim())?));
    }
    Ok(out)
}

fn parse_row(rec: &csv::StringRecord, idx: &HashMap<String, usize>) -> Result<PricingRequest> {
    let get = |name: &str| -> &str { idx.get(name).and_then(|&i| rec.get(i)).map(str::trim).unwrap_or("") };
    let req = |name: &str| -> Result<&str> {
        let v = get(name);
        if v.is_empty() {
            Err(Error::InvalidInput(format!("missing value for '{name}'")))
        } else {
            Ok(v)
        }
    };
    let id = req("id")?.to_string();
    let freq_s = req("frequency")?;
    let dc_s = req("day_count")?;
    let bdc_s = req("bdc")?;
    let bond = Bond {
        id,
        face: parse_f64("face", req("face")?)?,
        coupon_rate: parse_f64("coupon_rate", req("coupon_rate")?)?,
        issue_date: parse_date("issue_date", req("issue_date")?)?,
        maturity: parse_date("maturity_date", req("maturity_date")?)?,
        freq: Frequency::parse(freq_s).ok_or_else(|| Error::InvalidInput(format!("frequency: '{freq_s}'")))?,
        day_count: DayCount::parse(dc_s).ok_or_else(|| Error::InvalidInput(format!("day_count: '{dc_s}'")))?,
        bdc: BusinessDayConv::parse(bdc_s).ok_or_else(|| Error::InvalidInput(format!("bdc: '{bdc_s}'")))?,
        first_coupon: match get("first_coupon") {
            "" => None,
            v => Some(parse_date("first_coupon", v)?),
        },
        amortization: parse_amortization(get("amortization"))?,
    };
    let settle = parse_date("settle_date", req("settle_date")?)?;
    let qv = parse_f64("quote_value", req("quote_value")?)?;
    let qt = req("quote_type")?.to_ascii_lowercase();
    let input = match qt.as_str() {
        "yield" | "ytm" => QuoteInput::Yield(qv),
        "clean_price" | "clean" | "price" => QuoteInput::CleanPrice(qv),
        other => return Err(Error::InvalidInput(format!("quote_type: '{other}' (expected yield|clean_price)"))),
    };
    Ok(PricingRequest { bond, settle, input })
}

/// Header-driven. Fatal error only if the header is unreadable or lacks required columns;
/// each data row yields its own `Result`, with the row number in the error message.
/// Yields are decimals (0.0725 = 7.25%); clean prices are per 100 face.
pub fn read_requests<R: Read>(r: R) -> Result<Vec<Result<PricingRequest>>> {
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(true)
        .trim(csv::Trim::All)
        .flexible(true)
        .comment(Some(b'#'))
        .from_reader(r);
    let headers = rdr.headers().map_err(io_err)?.clone();
    let mut idx: HashMap<String, usize> = HashMap::new();
    for (i, h) in headers.iter().enumerate() {
        idx.entry(h.trim().trim_start_matches('\u{feff}').to_ascii_lowercase()).or_insert(i);
    }
    let missing: Vec<&str> = REQUIRED.iter().copied().filter(|c| !idx.contains_key(*c)).collect();
    if !missing.is_empty() {
        return Err(Error::InvalidInput(format!("missing required column(s): {}", missing.join(", "))));
    }
    let mut out = Vec::new();
    for (n, rec) in rdr.records().enumerate() {
        let row = n + 1;
        out.push(match rec {
            Err(e) => Err(Error::InvalidInput(format!("row {row}: {e}"))),
            Ok(rec) => parse_row(&rec, &idx).map_err(|e| Error::InvalidInput(format!("row {row}: {e}"))),
        });
    }
    Ok(out)
}

pub fn read_holidays<R: Read>(mut r: R) -> Result<Calendar> {
    let mut text = String::new();
    r.read_to_string(&mut text).map_err(io_err)?;
    let mut days = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim_start_matches('\u{feff}');
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        days.push(Date::parse(line).ok_or_else(|| Error::InvalidDate(format!("holidays line {}: '{line}'", n + 1)))?);
    }
    Ok(Calendar::with_holidays(days))
}

const HEADER: [&str; 11] =
    ["id", "clean", "dirty", "accrued", "ytm", "macaulay", "modified", "convexity", "dv01", "elasticity", "error"];

pub fn write_results<W: Write>(w: W, results: &[PricingResult]) -> Result<()> {
    let mut wtr = csv::Writer::from_writer(w);
    wtr.write_record(HEADER).map_err(io_err)?;
    for r in results {
        let f = |x: f64| if r.error.is_some() { String::new() } else { format!("{x:.10}") };
        wtr.write_record([
            r.id.clone(),
            f(r.clean),
            f(r.dirty),
            f(r.accrued),
            f(r.ytm),
            f(r.macaulay),
            f(r.modified),
            f(r.convexity),
            f(r.dv01),
            f(r.elasticity),
            r.error.clone().unwrap_or_default(),
        ])
        .map_err(io_err)?;
    }
    wtr.flush().map_err(io_err)?;
    Ok(())
}

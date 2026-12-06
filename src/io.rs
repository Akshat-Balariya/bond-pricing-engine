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
use rayon::prelude::*;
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

/// Column positions resolved once from the header (avoids per-row string-keyed lookups).
struct Cols {
    id: usize,
    face: usize,
    coupon_rate: usize,
    issue_date: usize,
    maturity_date: usize,
    frequency: usize,
    day_count: usize,
    bdc: usize,
    settle_date: usize,
    quote_type: usize,
    quote_value: usize,
    first_coupon: Option<usize>,
    amortization: Option<usize>,
}

impl Cols {
    fn from_index(idx: &HashMap<String, usize>) -> Cols {
        let c = |n: &str| idx[n];
        Cols {
            id: c("id"),
            face: c("face"),
            coupon_rate: c("coupon_rate"),
            issue_date: c("issue_date"),
            maturity_date: c("maturity_date"),
            frequency: c("frequency"),
            day_count: c("day_count"),
            bdc: c("bdc"),
            settle_date: c("settle_date"),
            quote_type: c("quote_type"),
            quote_value: c("quote_value"),
            first_coupon: idx.get("first_coupon").copied(),
            amortization: idx.get("amortization").copied(),
        }
    }
}

fn parse_row(rec: &csv::StringRecord, cols: &Cols) -> Result<PricingRequest> {
    let at = |i: usize| -> &str { rec.get(i).map(str::trim).unwrap_or("") };
    let opt = |i: Option<usize>| -> &str { i.map_or("", at) };
    let req = |name: &str, i: usize| -> Result<&str> {
        let v = at(i);
        if v.is_empty() {
            Err(Error::InvalidInput(format!("missing value for '{name}'")))
        } else {
            Ok(v)
        }
    };
    let id = req("id", cols.id)?.to_string();
    let freq_s = req("frequency", cols.frequency)?;
    let dc_s = req("day_count", cols.day_count)?;
    let bdc_s = req("bdc", cols.bdc)?;
    let bond = Bond {
        id,
        face: parse_f64("face", req("face", cols.face)?)?,
        coupon_rate: parse_f64("coupon_rate", req("coupon_rate", cols.coupon_rate)?)?,
        issue_date: parse_date("issue_date", req("issue_date", cols.issue_date)?)?,
        maturity: parse_date("maturity_date", req("maturity_date", cols.maturity_date)?)?,
        freq: Frequency::parse(freq_s).ok_or_else(|| Error::InvalidInput(format!("frequency: '{freq_s}'")))?,
        day_count: DayCount::parse(dc_s).ok_or_else(|| Error::InvalidInput(format!("day_count: '{dc_s}'")))?,
        bdc: BusinessDayConv::parse(bdc_s).ok_or_else(|| Error::InvalidInput(format!("bdc: '{bdc_s}'")))?,
        first_coupon: match opt(cols.first_coupon) {
            "" => None,
            v => Some(parse_date("first_coupon", v)?),
        },
        amortization: parse_amortization(opt(cols.amortization))?,
    };
    let settle = parse_date("settle_date", req("settle_date", cols.settle_date)?)?;
    let qv = parse_f64("quote_value", req("quote_value", cols.quote_value)?)?;
    let qt = req("quote_type", cols.quote_type)?;
    let input = if qt.eq_ignore_ascii_case("yield") || qt.eq_ignore_ascii_case("ytm") {
        QuoteInput::Yield(qv)
    } else if ["clean_price", "clean", "price"].iter().any(|k| qt.eq_ignore_ascii_case(k)) {
        QuoteInput::CleanPrice(qv)
    } else {
        let other = qt.to_ascii_lowercase();
        return Err(Error::InvalidInput(format!("quote_type: '{other}' (expected yield|clean_price)")));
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
    let cols = Cols::from_index(&idx);
    // Tokenizing is sequential (cheap); field parsing/validation runs in parallel, order preserved.
    let records: Vec<std::result::Result<csv::StringRecord, csv::Error>> = rdr.records().collect();
    Ok(records
        .into_par_iter()
        .enumerate()
        .map(|(n, rec)| {
            let row = n + 1;
            match rec {
                Err(e) => Err(Error::InvalidInput(format!("row {row}: {e}"))),
                Ok(rec) => parse_row(&rec, &cols).map_err(|e| Error::InvalidInput(format!("row {row}: {e}"))),
            }
        })
        .collect())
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

/// CSV-quote a field exactly as the `csv` crate's "necessary" style does.
fn push_field(buf: &mut Vec<u8>, v: &str) {
    if v.bytes().any(|c| matches!(c, b',' | b'"' | b'\n' | b'\r')) {
        buf.push(b'"');
        for c in v.bytes() {
            if c == b'"' {
                buf.push(b'"');
            }
            buf.push(c);
        }
        buf.push(b'"');
    } else {
        buf.extend_from_slice(v.as_bytes());
    }
}

fn format_chunk(chunk: &[PricingResult]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(chunk.len() * 140);
    for r in chunk {
        push_field(&mut buf, &r.id);
        let vals = [r.clean, r.dirty, r.accrued, r.ytm, r.macaulay, r.modified, r.convexity, r.dv01, r.elasticity];
        for x in vals {
            buf.push(b',');
            if r.error.is_none() {
                let _ = write!(buf, "{x:.10}");
            }
        }
        buf.push(b',');
        if let Some(e) = &r.error {
            push_field(&mut buf, e);
        }
        buf.push(b'\n');
    }
    buf
}

pub fn write_results<W: Write>(mut w: W, results: &[PricingResult]) -> Result<()> {
    w.write_all(HEADER.join(",").as_bytes()).map_err(io_err)?;
    w.write_all(b"
").map_err(io_err)?;
    // Rows are formatted in parallel in fixed-size chunks and written in order (deterministic).
    let chunks: Vec<Vec<u8>> = results.par_chunks(2048).map(format_chunk).collect();
    for c in &chunks {
        w.write_all(c).map_err(io_err)?;
    }
    w.flush().map_err(io_err)?;
    Ok(())
}

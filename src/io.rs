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

/// Parses one data row; `at(i)` returns field `i` trimmed ("" if absent).
fn parse_row<'a>(at: impl Fn(usize) -> &'a str, cols: &Cols) -> Result<PricingRequest> {
    let opt = |i: Option<usize>| -> &str { i.map_or("", &at) };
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
    } else if ["z_spread", "zspread", "z-spread"].iter().any(|k| qt.eq_ignore_ascii_case(k)) {
        QuoteInput::ZSpread(qv)
    } else {
        let other = qt.to_ascii_lowercase();
        return Err(Error::InvalidInput(format!("quote_type: '{other}' (expected yield|clean_price|z_spread)")));
    };
    Ok(PricingRequest { bond, settle, input })
}

fn reader_builder() -> csv::ReaderBuilder {
    let mut b = csv::ReaderBuilder::new();
    b.trim(csv::Trim::All).flexible(true).comment(Some(b'#'));
    b
}

/// Tokenizes and parses one line-aligned chunk of data rows, reusing a single `ByteRecord`.
/// Row errors are `InvalidInput(text)` without the row number; `parse_requests_chunked` adds it.
fn parse_chunk(chunk: &[u8], cols: &Cols) -> Vec<Result<PricingRequest>> {
    let mut rdr = reader_builder().has_headers(false).from_reader(chunk);
    let mut rec = csv::ByteRecord::new();
    let mut out = Vec::new();
    loop {
        let before = rdr.position().byte();
        match rdr.read_byte_record(&mut rec) {
            Ok(false) => break,
            Ok(true) => {
                if std::str::from_utf8(rec.as_slice()).is_err() {
                    out.push(Err(Error::InvalidInput("invalid UTF-8 in record".to_string())));
                    continue;
                }
                let at = |i: usize| -> &str {
                    rec.get(i).and_then(|f| std::str::from_utf8(f).ok()).map(str::trim).unwrap_or("")
                };
                out.push(parse_row(at, cols).map_err(|e| Error::InvalidInput(e.to_string())));
            }
            Err(e) => {
                out.push(Err(Error::InvalidInput(e.to_string())));
                if rdr.position().byte() == before {
                    break; // no progress: stop rather than loop forever
                }
            }
        }
    }
    out
}

/// Splits `body` into about `parts` pieces, each ending just after a '\n'. Only valid when no
/// field can contain a newline, i.e. the body has no quote characters.
fn line_chunks(body: &[u8], parts: usize) -> Vec<&[u8]> {
    let target = (body.len() / parts.max(1)).max(64 * 1024);
    let mut chunks = Vec::new();
    let mut rest = body;
    while rest.len() > target {
        match rest[target..].iter().position(|&c| c == b'\n') {
            Some(p) => {
                let (head, tail) = rest.split_at(target + p + 1);
                chunks.push(head);
                rest = tail;
            }
            None => break,
        }
    }
    if !rest.is_empty() {
        chunks.push(rest);
    }
    chunks
}

/// Header-driven. Fatal error only if the header is unreadable or lacks required columns;
/// each data row yields its own `Result`, with the row number in the error message.
/// Yields are decimals (0.0725 = 7.25%); clean prices are per 100 face.
pub fn read_requests<R: Read>(mut r: R) -> Result<Vec<Result<PricingRequest>>> {
    let mut data = Vec::new();
    r.read_to_end(&mut data).map_err(io_err)?;
    Ok(parse_requests_chunked(&data)?.into_iter().flatten().collect())
}

/// Same rows as `read_requests`, from bytes already in memory, left in the line-aligned chunks
/// they were parsed in (concatenating the chunks gives the rows in input order).
pub fn parse_requests_chunked(data: &[u8]) -> Result<Vec<Vec<Result<PricingRequest>>>> {
    let rc = RequestChunks::new(data, rayon::current_num_threads() * 4)?;
    Ok(rc.parse(0..rc.len(), 1))
}

/// A header-checked request CSV whose body is split into line-aligned chunks that are parsed on
/// demand, so a caller can parse, price and write a few chunks at a time (streaming).
pub struct RequestChunks<'a> {
    cols: Cols,
    chunks: Vec<&'a [u8]>,
}

impl<'a> RequestChunks<'a> {
    /// Reads the header (fatal error if it is unreadable or lacks required columns) and splits
    /// the body into about `target` chunks. Without quote characters no field can span lines, so
    /// the body is split at line ends; otherwise it stays one chunk.
    pub fn new(data: &'a [u8], target: usize) -> Result<RequestChunks<'a>> {
        let mut rdr = reader_builder().has_headers(true).from_reader(data);
        let headers = rdr.headers().map_err(io_err)?.clone();
        let mut idx: HashMap<String, usize> = HashMap::new();
        for (i, h) in headers.iter().enumerate() {
            idx.entry(h.trim().trim_start_matches('\u{feff}').to_ascii_lowercase()).or_insert(i);
        }
        let missing: Vec<&str> = REQUIRED.iter().copied().filter(|c| !idx.contains_key(*c)).collect();
        if !missing.is_empty() {
            return Err(Error::InvalidInput(format!("missing required column(s): {}", missing.join(", "))));
        }
        // Data rows start right after the header record.
        let start = (rdr.position().byte() as usize).min(data.len());
        let body = &data[start..];
        let chunks = if body.contains(&b'"') { vec![body] } else { line_chunks(body, target) };
        Ok(RequestChunks { cols: Cols::from_index(&idx), chunks })
    }

    /// Number of chunks.
    pub fn len(&self) -> usize {
        self.chunks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// Parses chunks `range` in parallel, in order. `first_row` is the 1-based data-row number
    /// of the first row of chunk `range.start`; row errors carry their row number.
    pub fn parse(&self, range: std::ops::Range<usize>, first_row: usize) -> Vec<Vec<Result<PricingRequest>>> {
        let cols = &self.cols;
        let mut parsed: Vec<Vec<Result<PricingRequest>>> =
            self.chunks[range].par_iter().map(|c| parse_chunk(c, cols)).collect();
        // Row numbers need each chunk's offset: prefix sums, then fix up the (rare) error
        // messages in parallel.
        let mut firsts = Vec::with_capacity(parsed.len());
        let mut acc = first_row;
        for c in &parsed {
            firsts.push(acc);
            acc += c.len();
        }
        parsed.par_iter_mut().zip(firsts).for_each(|(chunk, first)| {
            for (j, r) in chunk.iter_mut().enumerate() {
                if let Err(Error::InvalidInput(m)) = r {
                    *m = format!("row {}: {m}", first + j);
                }
            }
        });
        parsed
    }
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

/// Header line of the results CSV, newline included.
pub const RESULTS_HEADER: &str = "id,clean,dirty,accrued,ytm,macaulay,modified,convexity,dv01,elasticity,error\n";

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

/// Appends `x` formatted exactly as `format!("{x:.10}")` (correctly rounded, ties to even,
/// sign kept on negative zero), without going through `core::fmt`'s general float machinery.
/// Works on the exact binary value: x = m * 2^e, so N = round(m * 10^10 * 2^e) is computed in
/// u128 integer arithmetic. Values outside the fast range (|x| >= 2^40 or non-finite) use std.
pub(crate) fn push_fixed10(buf: &mut Vec<u8>, x: f64) {
    const SCALE: u128 = 10_000_000_000;
    let bits = x.to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i32;
    if biased >= 1023 + 40 {
        // Large or non-finite: rare; let std do it.
        let _ = write!(buf, "{x:.10}");
        return;
    }
    let frac = bits & ((1u64 << 52) - 1);
    let (m, e) = if biased == 0 { (frac, -1074) } else { (frac | (1u64 << 52), biased - 1075) };
    let p = u128::from(m) * SCALE; // < 2^87
    // biased < 1063 means e < 1063 - 1075 < 0: x always has a fractional binary exponent here.
    let n: u128 = {
        let s = (-e) as u32;
        if s >= 120 {
            0 // p / 2^s < 2^-33 < 1/2
        } else {
            let q = p >> s;
            let r = p & ((1u128 << s) - 1);
            let half = 1u128 << (s - 1);
            if r > half || (r == half && q & 1 == 1) { q + 1 } else { q }
        }
    };
    if bits >> 63 == 1 {
        buf.push(b'-');
    }
    // n < 2^40 * 10^10 < 2^74; split with u64 arithmetic whenever it fits (|x| < ~1.8e9).
    let (int, mut fr) = match u64::try_from(n) {
        Ok(n64) => (n64 / SCALE as u64, n64 % SCALE as u64),
        Err(_) => ((n / SCALE) as u64, (n % SCALE) as u64),
    };
    // integer part
    let mut tmp = [0u8; 20];
    let mut i = tmp.len();
    let mut v = int;
    loop {
        i -= 1;
        tmp[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    buf.extend_from_slice(&tmp[i..]);
    buf.push(b'.');
    let mut d = [b'0'; 10];
    for k in (0..5).rev() {
        let two = (fr % 100) as usize;
        fr /= 100;
        d[2 * k] = b'0' + (two / 10) as u8;
        d[2 * k + 1] = b'0' + (two % 10) as u8;
    }
    buf.extend_from_slice(&d);
}

fn format_chunk(chunk: &[PricingResult]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(chunk.len() * 140);
    for r in chunk {
        push_field(&mut buf, &r.id);
        let vals = [r.clean, r.dirty, r.accrued, r.ytm, r.macaulay, r.modified, r.convexity, r.dv01, r.elasticity];
        for x in vals {
            buf.push(b',');
            if r.error.is_none() {
                push_fixed10(&mut buf, x);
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

pub fn write_results<W: Write>(w: W, results: &[PricingResult]) -> Result<()> {
    write_slices(w, &[results])
}

/// `write_results` for results held in consecutive chunks (output is the chunks in order).
pub fn write_result_chunks<W: Write>(w: W, chunks: &[Vec<PricingResult>]) -> Result<()> {
    let slices: Vec<&[PricingResult]> = chunks.iter().map(Vec::as_slice).collect();
    write_slices(w, &slices)
}

/// Result rows (no header) as CSV bytes, formatted in parallel in fixed-size pieces. Writing the
/// pieces in order after `RESULTS_HEADER` gives exactly what `write_results` writes.
pub fn format_results(slices: &[&[PricingResult]]) -> Vec<Vec<u8>> {
    let pieces: Vec<&[PricingResult]> = slices.iter().flat_map(|s| s.chunks(2048)).collect();
    pieces.into_par_iter().map(format_chunk).collect()
}

fn write_slices<W: Write>(mut w: W, slices: &[&[PricingResult]]) -> Result<()> {
    w.write_all(RESULTS_HEADER.as_bytes()).map_err(io_err)?;
    // Rows are formatted in parallel and written in order (deterministic).
    for b in &format_results(slices) {
        w.write_all(b).map_err(io_err)?;
    }
    w.flush().map_err(io_err)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::push_fixed10;
    use std::io::Write;

    /// The fast fixed-point formatter must equal `{:.10}` byte for byte: ties (k * 2^-j round
    /// half to even), values next to decimal carries, random bit patterns across all exponents,
    /// realistic magnitudes, signed zeros, subnormals and the std fallback range.
    #[test]
    fn push_fixed10_matches_std() {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        let mut check = |x: f64| {
            a.clear();
            b.clear();
            push_fixed10(&mut a, x);
            write!(b, "{x:.10}").unwrap();
            assert_eq!(a, b, "{x:e} ({:#x})", x.to_bits());
        };
        let scale = if cfg!(debug_assertions) { 10 } else { 1 };
        for j in 1..=70 {
            for k in (0..20_000u64).step_by(scale) {
                let x = k as f64 * 2f64.powi(-j);
                for y in [x, -x, f64::from_bits(x.to_bits() + 1), f64::from_bits(x.to_bits().saturating_sub(1))] {
                    check(y);
                }
            }
        }
        for k in (0..200_000u64).step_by(scale) {
            let base = k as f64 * 1e-10;
            for y in [base, base + 5e-11, base - 5e-11, -base - 5e-11] {
                check(y);
                check(f64::from_bits(y.to_bits() + 1));
                check(f64::from_bits(y.to_bits().wrapping_sub(1)));
            }
        }
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        for _ in 0..(2_000_000 / scale) {
            check(f64::from_bits(next()));
            let u = (next() >> 11) as f64 / (1u64 << 53) as f64 - 0.5;
            check(u * 10f64.powi((next() % 16) as i32 - 6));
        }
        for x in [0.0, -0.0, 5e-324, -5e-324, f64::MIN_POSITIVE, 2f64.powi(40), 2f64.powi(40) - 1.0, 1e12, f64::MAX, f64::INFINITY, f64::NAN] {
            check(x);
        }
    }
}

use bond_engine::batch::{price_batch, price_one, PricingRequest, PricingResult, QuoteInput};
use bond_engine::calendar::Calendar;
use bond_engine::io::{read_holidays, read_requests, write_results};

const SAMPLE: &str = include_str!("../data/sample_bonds.csv");
const HOLIDAYS: &str = include_str!("../data/holidays_in.txt");

fn load() -> (Vec<Result<PricingRequest, bond_engine::error::Error>>, Calendar) {
    (read_requests(SAMPLE.as_bytes()).unwrap(), read_holidays(HOLIDAYS.as_bytes()).unwrap())
}

fn good(rows: Vec<Result<PricingRequest, bond_engine::error::Error>>) -> Vec<PricingRequest> {
    rows.into_iter().filter_map(|r| r.ok()).collect()
}

fn csv_of(res: &[PricingResult]) -> String {
    let mut buf = Vec::new();
    write_results(&mut buf, res).unwrap();
    String::from_utf8(buf).unwrap()
}

#[test]
fn sample_parses_fully() {
    let (rows, _) = load();
    assert_eq!(rows.len(), 17);
    let bad = rows.iter().filter(|r| r.is_err()).count();
    // BAD-ROW-DEMO parses but fails validation at pricing time.
    assert_eq!(bad, 0);
}

#[test]
fn order_is_preserved() {
    let (rows, cal) = load();
    let reqs = good(rows);
    let res = price_batch(&reqs, &cal);
    assert_eq!(res.len(), reqs.len());
    for (q, r) in reqs.iter().zip(&res) {
        assert_eq!(q.bond.id, r.id);
    }
}

#[test]
fn bad_row_does_not_fail_others() {
    let (rows, cal) = load();
    let reqs = good(rows);
    let res = price_batch(&reqs, &cal);
    let bad = res.iter().find(|r| r.id == "BAD-ROW-DEMO").unwrap();
    assert!(bad.error.is_some());
    let ok = res.iter().filter(|r| r.error.is_none()).count();
    assert_eq!(ok, res.len() - 1, "errors: {:?}", res.iter().filter_map(|r| r.error.as_ref()).collect::<Vec<_>>());
    for r in res.iter().filter(|r| r.error.is_none()) {
        assert!(r.clean.is_finite() && r.dirty.is_finite() && r.ytm.is_finite());
        assert!((r.dirty - r.clean - r.accrued).abs() < 1e-9);
    }
}

#[test]
fn malformed_csv_rows_become_err_entries() {
    let csv = "id,face,coupon_rate,issue_date,maturity_date,frequency,day_count,bdc,settle_date,quote_type,quote_value\n\
        A, 100 ,0.07,2024-01-15,2030-01-15,semiannual,30/360,following,2026-12-09,yield,0.07\n\
        B,100,xx,2024-01-15,2030-01-15,semiannual,30/360,following,2026-12-09,yield,0.07\n\
        C,100,0.07,2024-13-15,2030-01-15,semiannual,30/360,following,2026-12-09,yield,0.07\n\
        D,100,0.07,2024-01-15,2030-01-15,semiannual,30/360,following,,yield,0.07\n\
        E,100,0.07,2024-01-15,2030-01-15,semiannual,30/360,following,2026-12-09,bogus,0.07\n";
    let rows = read_requests(csv.as_bytes()).unwrap();
    assert_eq!(rows.len(), 5);
    assert!(rows[0].is_ok());
    assert!(rows[1..].iter().all(|r| r.is_err()));
    assert!(rows[3].as_ref().unwrap_err().to_string().contains("settle_date"));
}

#[test]
fn missing_required_column_is_fatal() {
    assert!(read_requests("id,face\nA,100\n".as_bytes()).is_err());
}

#[test]
fn holidays_comments_and_errors() {
    assert!(read_holidays("# c\n\n2026-01-26 # rep\n 2026-03-03 \n".as_bytes()).is_ok());
    assert!(read_holidays("not-a-date\n".as_bytes()).is_err());
}

#[test]
fn deterministic_across_runs_and_thread_counts() {
    let (rows, cal) = load();
    let mut reqs = good(rows);
    // enlarge so rayon actually splits work
    let base = reqs.clone();
    for _ in 0..20 {
        reqs.extend(base.iter().cloned());
    }
    let a = csv_of(&price_batch(&reqs, &cal));
    let b = csv_of(&price_batch(&reqs, &cal));
    assert_eq!(a, b);
    let run = |n: usize| {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(n).build().unwrap();
        pool.install(|| csv_of(&price_batch(&reqs, &cal)))
    };
    let one = run(1);
    assert_eq!(one, run(4));
    assert_eq!(one, a);
}

#[test]
fn yield_price_yield_round_trip() {
    let (rows, cal) = load();
    for req in good(rows) {
        let QuoteInput::Yield(y) = req.input else { continue };
        let r1 = price_one(&req, &cal);
        if r1.error.is_some() {
            continue;
        }
        let mut req2 = req.clone();
        req2.input = QuoteInput::CleanPrice(r1.clean);
        let r2 = price_one(&req2, &cal);
        assert!(r2.error.is_none(), "{}: {:?}", req.bond.id, r2.error);
        assert!((r2.ytm - y).abs() < 1e-9, "{}: {} vs {}", req.bond.id, r2.ytm, y);
        assert!((r2.dirty - r1.dirty).abs() < 1e-7, "{}", req.bond.id);
    }
}

#[test]
fn csv_write_format() {
    let res = vec![
        PricingResult { id: "X".into(), clean: 99.5, dirty: 100.25, accrued: 0.75, ytm: 0.0712, ..Default::default() },
        PricingResult { id: "Y".into(), error: Some("boom, \"quoted\"".into()), ..Default::default() },
    ];
    let out = csv_of(&res);
    let mut lines = out.lines();
    assert_eq!(lines.next().unwrap(), "id,clean,dirty,accrued,ytm,macaulay,modified,convexity,dv01,elasticity,error");
    assert!(lines.next().unwrap().starts_with("X,99.5000000000,100.2500000000,0.7500000000,0.0712000000,"));
    let y = lines.next().unwrap();
    assert!(y.starts_with("Y,,,,,,,,,,") && y.contains("\"boom, \"\"quoted\"\"\""));
    // read back with a csv reader: field count stable
    let mut rdr = csv::Reader::from_reader(out.as_bytes());
    assert_eq!(rdr.records().count(), 2);
}

/// The hand-rolled parallel writer must quote exactly like the `csv` crate (ids/errors with
/// commas, quotes and newlines) and emit empty numeric fields for error rows.
#[test]
fn writer_quoting_matches_csv_crate() {
    let nasty = ["plain", "a,b", "say \"hi\"", "line\nbreak", "cr\rhere", "", " padded "];
    let mut res = Vec::new();
    for (i, id) in nasty.iter().enumerate() {
        let mut r = PricingResult { id: id.to_string(), clean: 99.5, dirty: 100.25, ..Default::default() };
        if i % 2 == 0 {
            r.error = Some(format!("bad, \"value\" {i}\nline2"));
        }
        res.push(r);
    }
    let ours = csv_of(&res);
    let mut w = csv::Writer::from_writer(Vec::new());
    w.write_record(["id", "clean", "dirty", "accrued", "ytm", "macaulay", "modified", "convexity", "dv01", "elasticity", "error"]).unwrap();
    for r in &res {
        let f = |x: f64| if r.error.is_some() { String::new() } else { format!("{x:.10}") };
        w.write_record([r.id.clone(), f(r.clean), f(r.dirty), f(r.accrued), f(r.ytm), f(r.macaulay), f(r.modified), f(r.convexity), f(r.dv01), f(r.elasticity), r.error.clone().unwrap_or_default()]).unwrap();
    }
    let theirs = String::from_utf8(w.into_inner().unwrap()).unwrap();
    assert_eq!(ours, theirs);
}

/// Large input (several parse chunks): parallel chunked parsing must give the same rows, order,
/// row-numbered errors and prices as the single-chunk path a quote character forces.
#[test]
fn chunked_parsing_matches_single_chunk_parsing() {
    let mut body = String::new();
    for i in 0..20_000 {
        match i % 997 {
            3 => body.push_str("# a comment line
"),
            5 => body.push_str("
"),
            7 => body.push_str(&format!("BAD{i},100,0.05,2020-01-15,2030-01-15,semi,30/360,following,2025-03-03,yield,abc
")),
            _ => {}
        }
        let y = 0.02 + (i % 50) as f64 * 0.001;
        body.push_str(&format!(
            "B{i},100,0.0{},2020-01-15,2030-01-15,semi,30/360,following,2025-03-03,yield,{y}
",
            1 + i % 9
        ));
    }
    let head = "id,face,coupon_rate,issue_date,maturity_date,frequency,day_count,bdc,settle_date,quote_type,quote_value
";
    let plain = format!("{head}{body}");
    // Same data, but one id quoted: forces the sequential single-chunk path.
    let quoted = plain.replacen("B0,", "\"B0\",", 1);
    assert!(plain.len() > 1_000_000);
    let a = read_requests(plain.as_bytes()).unwrap();
    let b = read_requests(quoted.as_bytes()).unwrap();
    assert_eq!(a.len(), b.len());
    assert_eq!(a.len(), 20_000 + 21);
    let cal = Calendar::weekends_only();
    let mut errors = 0;
    for (n, (x, y)) in a.iter().zip(&b).enumerate() {
        match (x, y) {
            (Ok(p), Ok(q)) => {
                assert_eq!(p.bond.id, q.bond.id, "row {}", n + 1);
                let (rp, rq) = (price_one(p, &cal), price_one(q, &cal));
                assert_eq!(rp.clean.to_bits(), rq.clean.to_bits());
            }
            (Err(e), Err(f)) => {
                errors += 1;
                assert_eq!(e, f);
                assert!(e.to_string().starts_with(&format!("invalid input: row {}:", n + 1)), "{e}");
            }
            _ => panic!("row {} parsed differently", n + 1),
        }
    }
    assert_eq!(errors, 21);
}

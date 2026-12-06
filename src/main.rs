use bond_engine::batch::{price_one_owned_with, PricingResult};
use bond_engine::curve::Curve;
use bond_engine::demand::{self, DemandModel};
use bond_engine::calendar::Calendar;
use bond_engine::error::Error;
use bond_engine::io::{format_results, read_holidays, RequestChunks, RESULTS_HEADER};
use rayon::prelude::*;
use clap::{Parser, Subcommand};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

// Many small per-row allocations (ids, records) happen on all threads at once; mimalloc handles
// that much faster than the Windows system heap.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const SAMPLE_BONDS: &str = include_str!("../data/sample_bonds.csv");
const SAMPLE_HOLIDAYS: &str = include_str!("../data/holidays_in.txt");
const SAMPLE_CURVE: &str = include_str!("../data/sample_curve.csv");
const SAMPLE_CURVE_BONDS: &str = include_str!("../data/sample_curve_bonds.csv");
const SAMPLE_BIDS: &str = include_str!("../data/sample_bids.csv");

#[derive(Parser)]
#[command(name = "bond-engine", version, about = "Deterministic, high-throughput bond pricing engine")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Price every bond in a CSV file and write results as CSV.
    Price {
        /// Input CSV (see data/sample_bonds.csv).
        #[arg(short, long)]
        input: String,
        /// Holidays file: one YYYY-MM-DD per line, '#' comments allowed. Default: weekends only.
        #[arg(long)]
        holidays: Option<String>,
        /// Output CSV path (default: stdout).
        #[arg(short, long)]
        output: Option<String>,
        /// Worker threads (default: all cores).
        #[arg(short, long)]
        threads: Option<usize>,
        /// Yield discounting: `quantlib` (default; frequency x day-count year fraction, as
        /// QuantLib's compounded InterestRate) or `street` (regular coupon periods, Excel/SIFMA).
        #[arg(long, value_enum, default_value = "quantlib")]
        yield_convention: YieldArg,
        /// Zero curve CSV (`tenor_years,zero_rate`, continuously compounded). Enables
        /// `quote_type = z_spread` rows (quote_value = spread over the curve as a decimal).
        #[arg(long)]
        curve: Option<String>,
    },
    /// Investor demand, price/yield elasticity of demand and clearing level per bond.
    Demand {
        /// Bonds CSV (same format as `price`; yield or clean_price quotes).
        #[arg(short, long)]
        input: String,
        #[arg(long)]
        holidays: Option<String>,
        #[arg(short, long)]
        output: Option<String>,
        #[arg(short, long)]
        threads: Option<usize>,
        #[arg(long, value_enum, default_value = "isoelastic")]
        model: ModelArg,
        /// isoelastic: price elasticity of demand (negative), e.g. -3.
        #[arg(long, allow_hyphen_values = true)]
        elasticity: Option<f64>,
        /// isoelastic: demand (face notional) at each bond's quoted price.
        #[arg(long)]
        base_demand: Option<f64>,
        /// logistic: demand ceiling (face notional).
        #[arg(long)]
        max_demand: Option<f64>,
        /// logistic: yield (decimal) at which demand is half the ceiling.
        #[arg(long, allow_hyphen_values = true)]
        midpoint_yield: Option<f64>,
        /// logistic: steepness per 100 bp of yield.
        #[arg(long)]
        steepness: Option<f64>,
        /// Yield shocks in bp, comma separated.
        #[arg(long, default_value = "-25,-10,10,25", allow_hyphen_values = true)]
        shocks: String,
        /// Finite-difference bump in bp for the numerical elasticity check.
        #[arg(long, default_value_t = 0.25)]
        bump_bp: f64,
        /// Offered size (face notional): also solve for the clearing yield/price.
        #[arg(long)]
        offering: Option<f64>,
    },
    /// Fit an isoelastic demand curve (log-log OLS) to bids CSV (`price,quantity`).
    Calibrate {
        #[arg(long)]
        bids: String,
        /// Report the fitted demand at this price.
        #[arg(long)]
        reference_price: Option<f64>,
    },
    /// Price the bundled sample data end to end and print the results.
    Demo,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ModelArg {
    Isoelastic,
    Logistic,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum YieldArg {
    Street,
    Quantlib,
}

#[derive(Default)]
struct Stats {
    rows: usize,
    valid: usize,
    errors: usize,
    pricing: Duration,
}

/// Streams the CSV through parse -> price -> format in batches of chunks on a worker thread (each
/// step parallel on the rayon pool) while this thread writes the previous batch, so file output
/// overlaps computation and each batch's memory is reused by the next. Output order and bytes
/// are exactly those of `read_requests` + `price_one` + `write_results`.
fn run_batch(data: &[u8], cal: &Calendar, curve: Option<&Curve>, out: &mut dyn Write) -> Result<(), Error> {
    let threads = rayon::current_num_threads();
    let rc = RequestChunks::new(data, threads * 16)?;
    let per_batch = (threads * 2).max(1); // chunks per pipeline batch
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<Vec<u8>>>(2);
    let rc = &rc;
    let st = std::thread::scope(|s| -> Result<Stats, Error> {
        let producer = s.spawn(move || {
            let mut st = Stats::default();
            let mut first_row = 1usize;
            let mut start = 0usize;
            while start < rc.len() {
                let end = (start + per_batch).min(rc.len());
                let parsed = rc.parse(start..end, first_row);
                start = end;
                // 1-based row number of each chunk's first row (names rows that failed to parse).
                let mut firsts = Vec::with_capacity(parsed.len());
                for c in &parsed {
                    firsts.push(first_row);
                    first_row += c.len();
                }
                st.rows += parsed.iter().map(Vec::len).sum::<usize>();
                st.valid += parsed.par_iter().map(|c| c.iter().filter(|r| r.is_ok()).count()).sum::<usize>();
                let t0 = Instant::now();
                let results: Vec<Vec<PricingResult>> = parsed
                    .into_par_iter()
                    .zip(firsts)
                    .map(|(chunk, first)| {
                        chunk
                            .into_par_iter()
                            .enumerate()
                            .with_min_len(32)
                            .map(|(j, row)| match row {
                                Ok(req) => price_one_owned_with(req, cal, curve),
                                Err(e) => PricingResult {
                                    id: format!("row{}", first + j),
                                    error: Some(e.to_string()),
                                    ..Default::default()
                                },
                            })
                            .collect()
                    })
                    .collect();
                st.pricing += t0.elapsed();
                st.errors += results.par_iter().map(|c| c.iter().filter(|r| r.error.is_some()).count()).sum::<usize>();
                let slices: Vec<&[PricingResult]> = results.iter().map(Vec::as_slice).collect();
                let bufs = format_results(&slices);
                drop(slices);
                results.into_par_iter().for_each(drop); // free in parallel; the next batch reuses it
                if tx.send(bufs).is_err() {
                    break; // the writer stopped (write error)
                }
            }
            st
        });
        let write = || -> std::io::Result<()> {
            out.write_all(RESULTS_HEADER.as_bytes())?;
            for bufs in rx {
                for b in &bufs {
                    out.write_all(b)?;
                }
            }
            out.flush()
        };
        let written = write();
        let st = producer.join().expect("pricing worker panicked");
        written.map_err(|e| Error::Io(e.to_string()))?;
        Ok(st)
    })?;
    let secs = st.pricing.as_secs_f64();
    let rate = if secs > 0.0 { st.valid as f64 / secs } else { f64::INFINITY };
    eprintln!(
        "rows: {}  errors: {}  pricing time: {:.3} ms  throughput: {:.0} bonds/sec",
        st.rows,
        st.errors,
        secs * 1e3,
        rate
    );
    Ok(())
}

/// Demand analysis of every request (parallel, input order): CSV text, row count, error count.
fn demand_report(
    reqs: &[Result<bond_engine::batch::PricingRequest, Error>],
    cal: &Calendar,
    model: &DemandModel,
    shocks: &[f64],
    bump_bp: f64,
    offering: Option<f64>,
) -> (String, usize, usize) {
    let rows: Vec<(String, Result<demand::DemandAnalysis, String>)> = reqs
        .par_iter()
        .enumerate()
        .map(|(i, r)| match r {
            Ok(req) => (req.bond.id.clone(), demand::analyze(req, cal, model, shocks, bump_bp, offering).map_err(|e| e.to_string())),
            Err(e) => (format!("row{}", i + 1), Err(e.to_string())),
        })
        .collect();
    let errors = rows.iter().filter(|r| r.1.is_err()).count();
    let mut text = demand::csv_header(shocks);
    for (id, r) in &rows {
        text.push_str(&demand::format_csv(id, shocks, r));
    }
    (text, rows.len(), errors)
}

fn run(cli: Cli) -> Result<(), Error> {
    // The CLI defaults to QuantLib conventions for every command; `price` can override it.
    bond_engine::pricing::set_yield_convention(bond_engine::pricing::YieldConvention::QuantLib);
    match cli.cmd {
        Cmd::Price { input, holidays, output, threads, yield_convention, curve } => {
            let curve = match curve {
                Some(p) => Some(Curve::parse_csv(File::open(&p).map_err(|e| Error::Io(format!("{p}: {e}")))?)?),
                None => None,
            };
            bond_engine::pricing::set_yield_convention(match yield_convention {
                YieldArg::Street => bond_engine::pricing::YieldConvention::Street,
                YieldArg::Quantlib => bond_engine::pricing::YieldConvention::QuantLib,
            });
            if let Some(n) = threads {
                rayon::ThreadPoolBuilder::new()
                    .num_threads(n)
                    .build_global()
                    .map_err(|e| Error::InvalidInput(e.to_string()))?;
            }
            // One read at the file's size (no growing buffer).
            let data = std::fs::read(&input).map_err(|e| Error::Io(format!("{input}: {e}")))?;
            let cal = match holidays {
                Some(p) => {
                    read_holidays(File::open(&p).map_err(|e| Error::Io(format!("{p}: {e}")))?)?
                }
                None => Calendar::weekends_only(),
            };
            match output {
                Some(p) => {
                    let f = File::create(&p).map_err(|e| Error::Io(format!("{p}: {e}")))?;
                    run_batch(&data, &cal, curve.as_ref(), &mut BufWriter::new(f))
                }
                None => run_batch(&data, &cal, curve.as_ref(), &mut BufWriter::new(std::io::stdout().lock())),
            }
        }
        Cmd::Demand { input, holidays, output, threads, model, elasticity, base_demand, max_demand, midpoint_yield, steepness, shocks, bump_bp, offering } => {
            if let Some(n) = threads {
                rayon::ThreadPoolBuilder::new().num_threads(n).build_global().map_err(|e| Error::InvalidInput(e.to_string()))?;
            }
            let need = |v: Option<f64>, name: &str| v.ok_or_else(|| Error::InvalidInput(format!("--{name} is required for this model")));
            let model = match model {
                ModelArg::Isoelastic => DemandModel::Isoelastic { base_demand: need(base_demand, "base-demand")?, elasticity: need(elasticity, "elasticity")? },
                ModelArg::Logistic => DemandModel::Logistic {
                    max_demand: need(max_demand, "max-demand")?,
                    midpoint_yield: need(midpoint_yield, "midpoint-yield")?,
                    steepness_per_100bp: need(steepness, "steepness")?,
                },
            };
            model.validate()?;
            let shocks: Vec<f64> = shocks
                .split(',')
                .filter(|t| !t.trim().is_empty())
                .map(|t| t.trim().parse::<f64>().map_err(|e| Error::InvalidInput(format!("--shocks: {e}"))))
                .collect::<Result<_, _>>()?;
            let cal = match holidays {
                Some(p) => read_holidays(File::open(&p).map_err(|e| Error::Io(format!("{p}: {e}")))?)?,
                None => Calendar::weekends_only(),
            };
            let reqs = bond_engine::io::read_requests(File::open(&input).map_err(|e| Error::Io(format!("{input}: {e}")))?)?;
            let t0 = Instant::now();
            let (text, n, errors) = demand_report(&reqs, &cal, &model, &shocks, bump_bp, offering);
            let secs = t0.elapsed().as_secs_f64();
            match output {
                Some(p) => std::fs::write(&p, text).map_err(|e| Error::Io(format!("{p}: {e}")))?,
                None => print!("{text}"),
            }
            eprintln!("rows: {n}  errors: {errors}  demand analysis time: {:.3} ms", secs * 1e3);
            Ok(())
        }
        Cmd::Calibrate { bids, reference_price } => {
            let b = demand::read_bids(File::open(&bids).map_err(|e| Error::Io(format!("{bids}: {e}")))?)?;
            let fit = demand::calibrate_isoelastic(&b)?;
            println!("bids: {}  elasticity: {:.6}  intercept: {:.6}  r_squared: {:.6}", fit.n, fit.elasticity, fit.intercept, fit.r_squared);
            if let Some(p) = reference_price {
                println!("fitted demand at price {p}: {:.4}", fit.demand_at(p));
            }
            Ok(())
        }
        Cmd::Demo => {
            let cal = read_holidays(SAMPLE_HOLIDAYS.as_bytes())?;
            println!("# 1. Pricing: data/sample_bonds.csv (QuantLib yield convention)");
            run_batch(SAMPLE_BONDS.as_bytes(), &cal, None, &mut BufWriter::new(std::io::stdout().lock()))?;
            let curve = Curve::parse_csv(SAMPLE_CURVE.as_bytes())?;
            println!("
# 2. Market data: z-spread quotes priced off data/sample_curve.csv");
            run_batch(SAMPLE_CURVE_BONDS.as_bytes(), &cal, Some(&curve), &mut BufWriter::new(std::io::stdout().lock()))?;
            let fit = demand::calibrate_isoelastic(&demand::read_bids(SAMPLE_BIDS.as_bytes())?)?;
            println!(
                "
# 3. Demand: elasticity {:.4} fitted to data/sample_bids.csv (R^2 {:.4}); offering 1.5e6 per bond",
                fit.elasticity, fit.r_squared
            );
            let model = DemandModel::Isoelastic { base_demand: 1.0e6, elasticity: fit.elasticity };
            let reqs = bond_engine::io::read_requests(SAMPLE_BONDS.as_bytes())?;
            let (text, _, _) = demand_report(&reqs, &cal, &model, &[-25.0, 25.0], 0.25, Some(1.5e6));
            print!("{text}");
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

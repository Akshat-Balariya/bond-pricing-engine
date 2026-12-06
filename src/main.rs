use bond_engine::batch::{price_batch, PricingRequest, PricingResult};
use bond_engine::calendar::Calendar;
use bond_engine::error::Error;
use bond_engine::io::{read_holidays, read_requests, write_results};
use clap::{Parser, Subcommand};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::process::ExitCode;
use std::time::Instant;

const SAMPLE_BONDS: &str = include_str!("../data/sample_bonds.csv");
const SAMPLE_HOLIDAYS: &str = include_str!("../data/holidays_in.txt");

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
    },
    /// Price the bundled sample data end to end and print the results.
    Demo,
}

fn run_batch(
    rows: Vec<Result<PricingRequest, Error>>,
    cal: &Calendar,
    out: &mut dyn Write,
) -> Result<(), Error> {
    let total = rows.len();
    let mut reqs = Vec::new();
    // slot[i] = Ok(index into reqs) or Err(parse error text)
    let mut slots = Vec::with_capacity(total);
    for r in rows {
        match r {
            Ok(q) => {
                slots.push(Ok(reqs.len()));
                reqs.push(q);
            }
            Err(e) => slots.push(Err(e.to_string())),
        }
    }
    let t0 = Instant::now();
    let mut priced: Vec<Option<PricingResult>> = price_batch(&reqs, cal).into_iter().map(Some).collect();
    let elapsed = t0.elapsed();
    let results: Vec<PricingResult> = slots
        .into_iter()
        .enumerate()
        .map(|(i, s)| match s {
            Ok(k) => priced[k].take().expect("each slot used once"),
            Err(msg) => PricingResult { id: format!("row{}", i + 1), error: Some(msg), ..Default::default() },
        })
        .collect();
    write_results(&mut *out, &results)?;
    out.flush().map_err(|e| Error::Io(e.to_string()))?;
    let errors = results.iter().filter(|r| r.error.is_some()).count();
    let secs = elapsed.as_secs_f64();
    let rate = if secs > 0.0 { reqs.len() as f64 / secs } else { f64::INFINITY };
    eprintln!(
        "rows: {total}  errors: {errors}  pricing time: {:.3} ms  throughput: {:.0} bonds/sec",
        secs * 1e3,
        rate
    );
    Ok(())
}

fn run(cli: Cli) -> Result<(), Error> {
    match cli.cmd {
        Cmd::Price { input, holidays, output, threads } => {
            if let Some(n) = threads {
                rayon::ThreadPoolBuilder::new()
                    .num_threads(n)
                    .build_global()
                    .map_err(|e| Error::InvalidInput(e.to_string()))?;
            }
            let f = File::open(&input).map_err(|e| Error::Io(format!("{input}: {e}")))?;
            let rows = read_requests(f)?;
            let cal = match holidays {
                Some(p) => {
                    read_holidays(File::open(&p).map_err(|e| Error::Io(format!("{p}: {e}")))?)?
                }
                None => Calendar::weekends_only(),
            };
            match output {
                Some(p) => {
                    let f = File::create(&p).map_err(|e| Error::Io(format!("{p}: {e}")))?;
                    run_batch(rows, &cal, &mut BufWriter::new(f))
                }
                None => run_batch(rows, &cal, &mut BufWriter::new(std::io::stdout().lock())),
            }
        }
        Cmd::Demo => {
            let rows = read_requests(SAMPLE_BONDS.as_bytes())?;
            let cal = read_holidays(SAMPLE_HOLIDAYS.as_bytes())?;
            run_batch(rows, &cal, &mut BufWriter::new(std::io::stdout().lock()))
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

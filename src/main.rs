use bond_engine::batch::{price_one_owned, PricingResult};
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
fn run_batch(data: &[u8], cal: &Calendar, out: &mut dyn Write) -> Result<(), Error> {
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
                                Ok(req) => price_one_owned(req, cal),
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

fn run(cli: Cli) -> Result<(), Error> {
    match cli.cmd {
        Cmd::Price { input, holidays, output, threads } => {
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
                    run_batch(&data, &cal, &mut BufWriter::new(f))
                }
                None => run_batch(&data, &cal, &mut BufWriter::new(std::io::stdout().lock())),
            }
        }
        Cmd::Demo => {
            let cal = read_holidays(SAMPLE_HOLIDAYS.as_bytes())?;
            run_batch(SAMPLE_BONDS.as_bytes(), &cal, &mut BufWriter::new(std::io::stdout().lock()))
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

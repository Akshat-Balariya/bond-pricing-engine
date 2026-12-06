# Benchmarks

All numbers below were measured on the machine described here; nothing is estimated.

## Environment

| Item | Value |
|---|---|
| CPU | Intel Core i9-14900HX (24 cores / 32 logical threads; hybrid P+E cores) |
| RAM | 31.7 GB |
| OS | Windows 11 Pro 10.0.26300 |
| rustc / cargo | 1.100.1 (2026-11-25) / 1.100.1 |
| Python (baseline) | 3.14.3 (CPython, no numpy) |
| Release profile | `opt-level = 3`, `lto = "fat"`, `codegen-units = 1` (no target-cpu=native) |
| Parallelism | rayon, `--threads N` or all logical cores by default |
| Date | 2026-12-06 |

Laptop-class hybrid CPU, not pinned, not isolated; expect a few percent run-to-run noise (3 runs shown/consistent).

## Data

`bench/gen_data.py 100000` (seed fixed): 100,000 rows, 9.97 MB CSV; ~8% zero-coupon, frequencies annual/semi/quarterly/monthly (weights 25/50/17/8 among coupon bonds), six day counts, four BDCs, 1-30y maturities, coupons 0-14%, yields 3-15%, ~20% of coupon bonds quoted by clean price. Settlement 2026-12-09, weekends-only calendar. 0 errors on all 100,000 rows. Output is 13.2 MB.

## Results

### End-to-end CLI, 100k bonds (`bond-engine price`)

"Pricing time" is what the CLI prints (parallel price_batch only; excludes CSV parse and write). "Wall" is the whole process (PowerShell Measure-Command, 3 runs).

| Threads | Pricing time | Pricing throughput | Wall (parse + price + write) |
|---|---|---|---|
| 1 | 1239 ms | 80.7k bonds/s | 2.15 - 2.49 s |
| 2 | ~695 ms | ~144k bonds/s | - |
| 4 | ~367 ms | ~272k bonds/s | - |
| 8 | ~200 ms | ~495k bonds/s | - |
| 16 | ~160 ms | ~623k bonds/s | - |
| 32 (default) | 119 - 123 ms | 811k - 838k bonds/s | 1.08 - 1.11 s |

Output at 1 thread and default threads is byte-identical (`cmp`), i.e. parallelism is deterministic.

Thread scaling: 1 -> 8 threads is 6.1x; 1 -> 32 is ~10.3x. The 32 logical threads include 16 slower E-cores / hyperthreads, so sub-linear scaling is expected on this CPU.

### Criterion (`cargo bench`, in-memory, no I/O)

| Benchmark | Time | Throughput |
|---|---|---|
| schedule build, 10y semiannual | 5.28 us | 189k/s |
| schedule build, 30y monthly (360 flows) | 75.9 us | 13.2k/s |
| dirty price from yield, 10y semi (20 flows) | 215 ns | 4.65M/s |
| dirty price from yield, 30y monthly | 1.18 us | 847k/s |
| yield from clean price, 10y semi | 1.16 us | 865k/s |
| risk (Mac/mod dur, convexity, DV01), 10y semi | 285 ns | 3.5M/s |
| price_batch, 1,000 bonds | 2.59 ms | 386k bonds/s |
| price_batch, 10,000 bonds | 16.1 ms | 621k bonds/s |
| price_batch, 100,000 bonds | 145.7 ms | 687k bonds/s |

(Criterion central estimates; `sample_size` 10-30, ~1-2 s measurement each. The in-bench generator uses its own LCG and a slightly different mix than `gen_data.py`, so `price_batch/100000` is not directly the same workload as the CLI row above.)

### Python baseline (like-for-like subset)

`bench/baseline.py` can only price semiannual 30/360 and annual ACT/ACT coupon bonds: 11,444 of the 100,000 rows. For those it builds the coupon schedule, computes accrued, and either prices from yield or solves yield from clean price by bisection (60 iterations max). It does NOT compute risk measures and applies no business-day adjustment.

To compare fairly, the same 11,444 rows were written to a subset CSV and run through the Rust CLI:

| Implementation | Time for 11,444 bonds | Throughput | Speedup vs Python |
|---|---|---|---|
| Python baseline (1 core) | 1.26 s | 9.05k - 9.09k bonds/s | 1x |
| Rust engine, 1 thread | 94.1 - 94.4 ms | 121k - 122k bonds/s | ~13x |
| Rust engine, 32 threads | 21.9 - 24.7 ms | 463k - 522k bonds/s | ~51 - 58x |

The Rust side does strictly more work per bond (full risk set: Macaulay/modified duration, convexity, DV01, elasticity; business-day-adjusted pay dates), so the speedup is conservative on that axis. One bias favours Rust: Rust pricing time excludes CSV parsing, while the Python timed loop includes ISO-date and float string parsing of each row (small relative to the pricing loop, but it does favour Rust slightly). Reported speedups are for pricing compute only, not end-to-end wall time.

Correctness cross-check: on unadjusted-BDC semiannual yield-quoted rows, Python and Rust clean prices match to ~1e-11 per 100 (median); they differ by up to ~0.04 per 100 only on bonds with month-end maturities, where the engine applies its end-of-month rule and the baseline does not.

## Findings / hot spots

- Schedule construction dominates compute: ~5.3 us per 10y semiannual bond versus 0.2 us for a price evaluation and ~1.2 us for a full yield solve. At ~12.4 us/bond single-threaded across the mixed book, schedule build is the majority of per-bond cost (30y monthly bonds take ~76 us just to build).
- End-to-end wall time is dominated by I/O, not pricing: at default threads pricing is ~0.12 s of a ~1.1 s run, so ~0.95 s (parse + 10-decimal formatting + write of 100k rows) is single-threaded CSV work. Further pricing speedups barely move the CLI wall time; parallel parsing / faster float formatting would.
- Small batches under-use the machine: price_batch at 1k bonds reaches 386k/s versus ~690k/s at 100k (rayon fork/join overhead and ramp-up).
- Yield solve (~1.16 us, ~5 price evaluations' worth) is cheap relative to schedule build; caching schedules would help only if bonds are re-priced repeatedly (e.g. scenario/risk ladders).

## Methodology and caveats

- Criterion benchmarks use `black_box` on inputs, weekends-only calendar, settle 2026-12-09; the batch benchmarks use `iter_batched` with `PerIteration` and a pre-built request vector, so only `price_batch` is timed.
- CLI figures come from the binary's own timer plus an external wall-clock; each configuration was run 3 times; values marked `~` are approximate (read from the 3 runs, which agreed within ~5%).
- Python baseline is single-threaded CPython 3.14 with no numpy/JIT; a numpy-vectorized or Numba implementation would be considerably faster than this naive loop and would narrow the gap. The speedup figure compares against deliberately straightforward code.
- The Python baseline uses simplified conventions (no calendars, no end-of-month rule, ACT/ACT as actual/actual-in-period) and covers ~11% of the generated rows; no speedup is claimed for the other ~89% of rows.
- Results are from one machine with a hybrid CPU under normal desktop load; absolute numbers will vary, ratios are more portable.
- Reproduce with the commands in `bench/README.md`.

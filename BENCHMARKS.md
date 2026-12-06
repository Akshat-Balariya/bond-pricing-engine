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

All figures below were measured on 2026-12-06 with the laptop on AC power (Windows "High performance" plan, no other cargo/rustc jobs running), on the final audited code (commit `56f8c7b`). Earlier runs on battery were about 3x slower and are superseded.

### End-to-end CLI, 100k bonds (`bond-engine price`)

"Pricing time" is what the CLI prints (parallel price_batch only; excludes CSV parse and write). "Wall" is the whole process (PowerShell Measure-Command, one run each).

| Threads | Pricing time (3 runs) | Pricing throughput | Wall (parse + price + write) |
|---|---|---|---|
| 1 | 243 - 245 ms | 408k - 412k bonds/s | 0.43 s |
| 32 (default) | 31 - 51 ms | 1.96M - 3.20M bonds/s | 0.16 - 0.20 s |

Pricing speedup from 1 to 32 threads is about 8-13x (hybrid CPU: 16 of the 32 logical threads are E-cores / hyperthreads, so sub-linear scaling is expected; the default-thread runs are noisy). Determinism (bitwise-identical output across thread counts and runs) is enforced by tests, not just by this benchmark.

### Criterion (`cargo bench`, in-memory, no I/O)

| Benchmark | Time | Throughput |
|---|---|---|
| schedule build, 10y semiannual | 0.93 us | 1.07M/s |
| schedule build, 30y monthly (360 flows) | 12.6 us | 79k/s |
| dirty price from yield, 10y semi (20 flows) | 52 ns | 19M/s |
| dirty price from yield, 30y monthly | 309 ns | 3.2M/s |
| yield from clean price, 10y semi | 295 ns | 3.4M/s |
| risk (Mac/mod dur, convexity, DV01), 10y semi | 66 ns | 15M/s |
| price_batch, 1,000 bonds | 325 us | 3.08M bonds/s |
| price_batch, 10,000 bonds | 2.66 ms | 3.77M bonds/s |
| price_batch, 100,000 bonds | 24.0 ms | 4.18M bonds/s |

(Criterion central estimates; `sample_size` 10-30, ~1-2 s measurement each. The in-bench generator uses its own LCG and a slightly different mix than `gen_data.py`, so `price_batch/100000` is not the same workload as the CLI row above.)

### Python baseline (like-for-like subset)

`bench/baseline.py` can only price semiannual 30/360 and annual ACT/ACT coupon bonds: 11,444 of the 100,000 rows. For those it builds the coupon schedule, computes accrued, and either prices from yield or solves yield from clean price by bisection (60 iterations max). It does NOT compute risk measures and applies no business-day adjustment.

The same 11,444 rows were written to a subset CSV and run through the Rust CLI:

| Implementation | Time for 11,444 bonds | Throughput | Speedup vs Python |
|---|---|---|---|
| Python baseline (1 core) | 374 - 380 ms | 30.1k - 30.6k bonds/s | 1x |
| Rust engine, 1 thread | 18.4 - 19.8 ms | 579k - 623k bonds/s | ~19 - 21x |
| Rust engine, 32 threads | 4.0 - 4.3 ms | 2.68M - 2.85M bonds/s | ~88 - 94x |

The Rust side does strictly more work per bond (full risk set: Macaulay/modified duration, convexity, DV01, elasticity; business-day-adjusted pay dates), so the speedup is conservative on that axis. One bias favours Rust: Rust pricing time excludes CSV parsing, while the Python timed loop includes ISO-date and float string parsing of each row. Reported speedups are for pricing compute only, not end-to-end wall time.

Correctness cross-check (earlier run): on unadjusted-BDC semiannual yield-quoted rows, Python and Rust clean prices match to ~1e-11 per 100 (median); they differ by up to ~0.04 per 100 only on bonds with month-end maturities, where the engine applies its end-of-month rule and the baseline does not.

## Findings / hot spots

- Schedule construction is still the largest compute cost: ~0.93 us per 10y semiannual bond versus 52 ns for a price evaluation and ~295 ns for a full yield solve (30y monthly bonds take ~12.6 us to build). Single-threaded the mixed book averages ~2.4 us per bond.
- End-to-end wall time is still mostly I/O: at default threads pricing is ~0.03-0.05 s of a ~0.16-0.20 s run. Field parsing and output formatting are now parallel (allocation-free formatting into per-chunk buffers, column indices resolved once, no result cloning), cutting wall time from ~0.32 s to ~0.16-0.20 s (5 runs each, same machine, byte-identical output, old vs new binary). What remains single-threaded is CSV tokenizing and the file read/write.
- Small batches under-use the machine: price_batch at 1k bonds reaches 3.1M/s versus 4.2M/s at 100k (rayon fork/join overhead and ramp-up).
- Caching schedules would help only if bonds are re-priced repeatedly (e.g. scenario/risk ladders).

## Methodology and caveats

- Criterion benchmarks use `black_box` on inputs, weekends-only calendar, settle 2026-12-09; the batch benchmarks use `iter_batched` with `PerIteration` and a pre-built request vector, so only `price_batch` is timed.
- CLI figures come from the binary's own timer plus an external wall-clock; pricing-time rows show 3 runs; wall times are a single run.
- Python baseline is single-threaded CPython 3.14 with no numpy/JIT; a numpy-vectorized or Numba implementation would be considerably faster than this naive loop and would narrow the gap. The speedup figure compares against deliberately straightforward code.
- The Python baseline uses simplified conventions (no calendars, no end-of-month rule, ACT/ACT as actual/actual-in-period) and covers ~11% of the generated rows; no speedup is claimed for the other ~89% of rows.
- Results are from one machine with a hybrid CPU under normal desktop load; absolute numbers will vary, ratios are more portable.
- Reproduce with the commands in `bench/README.md`.

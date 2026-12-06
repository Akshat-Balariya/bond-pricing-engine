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
| Release profile | `opt-level = 3`, `lto = "fat"`, `codegen-units = 1` (no target-cpu=native); CLI uses mimalloc |
| Parallelism | rayon, `--threads N` or all logical cores by default |
| Date | 2026-12-06 |

Laptop-class hybrid CPU, not pinned, not isolated; expect a few percent run-to-run noise (3 runs shown/consistent).

## Data

`bench/gen_data.py 100000` (seed fixed): 100,000 rows, 9.97 MB CSV; ~8% zero-coupon, frequencies annual/semi/quarterly/monthly (weights 25/50/17/8 among coupon bonds), six day counts, four BDCs, 1-30y maturities, coupons 0-14%, yields 3-15%, ~20% of coupon bonds quoted by clean price. Settlement 2026-12-09, weekends-only calendar. 0 errors on all 100,000 rows. Output is 13.2 MB.

## Results

Measured on 2026-12-06, laptop on AC power (checked: `BatteryStatus.PowerOnline = True`, Windows "High performance" plan), no other cargo/rustc jobs running. Three release binaries were compared:

- **Original**: commit `d82a7aa`, before any of this work.
- **Pass 1**: the first performance pass (parallel chunked parsing, faster schedules, fused pricing, mimalloc).
- **Final**: pass 1 plus the second pass described under "What changed" (incremental date grid, faster day->date conversion, exact fast number formatting, allocation-free enum parsing, streaming CLI).

Method: datasets from `gen_data.py` (10k, 100k and 1M rows; 1M = 99.7 MB). "edge-60k" is 60k rows of the 100k set with ~1% invalid rows, comments, blank lines and CRLF line endings. For each configuration, one warm-up run of each binary, then the three binaries alternate run by run. Medians are shown with [min-max] for the final build. "Pricing" is the time the CLI prints; "wall" is the whole process timed from Python (`perf_counter` around `subprocess`); "peak memory" is the process peak working set (`GetProcessMemoryInfo`). **All three binaries produced byte-identical output in every configuration (14 of 14).** Final-build output was also compared with the original on a header-only file, a quoted single-chunk file, stdout output and `demo`; all identical.

### Whole-process wall time and peak memory (the number a user waits for)

| Rows | Threads | Original | Pass 1 | **Final** | Final vs original | Peak memory orig / pass 1 / final |
|---|---|---|---|---|---|---|
| 10k | 1 | 45.9 ms | 29.5 ms | **24.4 ms** [23.4-25.5] | 1.88x | 10 / 17 / 9 MiB |
| 10k | 32 | 22.7 ms | 15.5 ms | **13.7 ms** [13.4-15.3] | 1.66x | 22 / 26 / 22 MiB |
| 100k | 1 | 400 ms | 221 ms | **167 ms** [167-179] | 2.39x | 55 / 65 / 33 MiB |
| 100k | 4 | 186 ms | 82.3 ms | **57.8 ms** [56.7-58.1] | 3.22x | 58 / 100 / 27 MiB |
| 100k | 8 | 150 ms | 57.8 ms | **40.6 ms** [39.9-43.4] | 3.70x | 61 / 102 / 27 MiB |
| 100k | 16 | 138 ms | 48.7 ms | **34.5 ms** [33.8-35.7] | 4.00x | 67 / 93 / 37 MiB |
| 100k | 32 | 129 ms | 46.9 ms | **33.3 ms** [32.2-38.0] | 3.86x | 78 / 99 / 55 MiB |
| 100k+holidays | 32 | 132 ms | 47.7 ms | **33.7 ms** [33.0-36.8] | 3.90x | 75 / 97 / 55 MiB |
| edge-60k | 32 | 80.2 ms | 34.4 ms | **26.2 ms** [25.6-29.8] | 3.06x | 58 / 71 / 46 MiB |
| 1M | 1 | 3920 ms | 2162 ms | **1594 ms** [1582-1609] | 2.46x | 505 / 475 / 155 MiB |
| 1M | 8 | 1268 ms | 477 ms | **312 ms** [309-331] | 4.06x | 512 / 520 / 226 MiB |
| 1M | 32 | 1070 ms | 348 ms | **206 ms** [199-212] | 5.20x | 538 / 677 / 223 MiB |
| subset11k | 1 | 42.0 ms | 27.3 ms | **20.9 ms** [20.2-22.4] | 2.00x | 11 / 17 / 8 MiB |
| subset11k | 32 | 22.6 ms | 15.4 ms | **13.3 ms** [12.7-14.0] | 1.70x | 19 / 26 / 20 MiB |

The final build is 2.4-5.2x faster than the original end to end on 100k+ rows (1.7-1.9x on 10k rows, where process start-up dominates). **Peak memory is now lower than the original** (1M rows: 538 → 223 MiB at 32 threads, 505 → 155 MiB on 1 thread). Streaming reuses each batch's memory for the next batch, which removes the extra memory mimalloc cost in pass 1.

### Pricing time (CLI-reported; parsing and writing excluded)

| Rows | Threads | Original | Pass 1 | **Final** | Final vs original |
|---|---|---|---|---|---|
| 10k | 1 | 25.3 ms | 11.4 ms | **10.00 ms** [9.70-10.4] | 2.53x |
| 10k | 32 | 5.29 ms | 1.68 ms | **1.35 ms** [1.17-1.56] | 3.93x |
| 100k | 1 | 248 ms | 111 ms | **95.8 ms** [95.1-102] | 2.59x |
| 100k | 4 | 79.2 ms | 29.9 ms | **26.4 ms** [26.0-26.7] | 3.00x |
| 100k | 8 | 49.2 ms | 15.1 ms | **14.1 ms** [13.6-15.8] | 3.48x |
| 100k | 16 | 39.7 ms | 10.5 ms | **9.72 ms** [9.42-10.1] | 4.08x |
| 100k | 32 | 30.1 ms | 7.50 ms | **6.58 ms** [6.40-10.1] | 4.58x |
| 100k+holidays | 32 | 33.8 ms | 8.01 ms | **7.31 ms** [7.03-9.05] | 4.62x |
| edge-60k | 32 | 15.0 ms | 4.80 ms | **4.31 ms** [4.15-6.68] | 3.47x |
| 1M | 1 | 2440 ms | 1122 ms | **964 ms** [956-973] | 2.53x |
| 1M | 8 | 375 ms | 162 ms | **141 ms** [139-153] | 2.66x |
| 1M | 32 | 203 ms | 74.2 ms | **71.1 ms** [67.6-74.9] | 2.86x |
| subset11k | 1 | 19.2 ms | 8.14 ms | **6.70 ms** [6.55-6.94] | 2.87x |
| subset11k | 32 | 4.44 ms | 1.05 ms | **0.89 ms** [0.79-1.17] | 4.98x |

Single thread: **~1.04M bonds/s** (100k: 95.8 ms; 1M: 964 ms), up from ~0.40M originally. 32 threads: ~14-15M bonds/s. In the final build the CLI timer sums the pricing step of each streamed batch.

### Where the time goes now (1M rows, 32 threads)

Before streaming, the in-process phases ran one after another: read 26 ms, parse 43-64 ms, CLI row shuffling ~40 ms, price ~66 ms, format and write ~65 ms. The final CLI reads the file (~26 ms, one read at the file's size), then overlaps parse → price → format for batch N+1 with the file write of batch N. The ~70 ms needed to write the 132 MB result file now hides behind computation instead of adding to it. Total wall time is 206 ms.

### Criterion (`cargo bench`, in-memory, no I/O, no mimalloc)

| Benchmark | Original | Pass 1 | **Final** | Final vs original |
|---|---|---|---|---|
| schedule build, 10y semiannual | 929.6 ns | 405.7 ns | **243.5 ns** | 3.82x |
| schedule build, 30y monthly (360 flows) | 12.54 us | 4.83 us | **2.52 us** | 4.98x |
| dirty price from yield, 10y semi (20 flows) | 52.3 ns | 49.7 ns | **37.5 ns** | 1.39x |
| dirty price from yield, 30y monthly | 307.0 ns | 303.9 ns | **296.4 ns** | 1.04x |
| yield from clean price, 10y semi | 295.5 ns | 281.5 ns | **263.9 ns** | 1.12x |
| risk (Mac/mod dur, convexity, DV01), 10y semi | 67.6 ns | 66.2 ns | **54.3 ns** | 1.24x |
| price_batch, 1,000 bonds | 330.8 us | 330.5 us | **279.2 us** | 1.18x |
| price_batch, 10,000 bonds | 2.616 ms | 1.351 ms | **1.185 ms** | 2.21x |
| price_batch, 100,000 bonds | 23.97 ms | 11.26 ms | **9.34 ms** | 2.57x |

(Criterion central estimates; `sample_size` 10-30, ~1-2 s measurement each. The single-function gains in the final column come from the faster day->date conversion used by accrued interest and day counts. `price_batch/1000` is mostly the cost of waking 32 rayon workers. The in-bench generator uses its own LCG and mix, so `price_batch/100000` is not the same workload as the CLI rows.)

### Python baseline (like-for-like subset)

`bench/baseline.py` can only price semiannual 30/360 and annual ACT/ACT coupon bonds: 11,444 of the 100,000 rows. For those it builds the coupon schedule, computes accrued, and either prices from yield or solves yield from clean price by bisection (60 iterations max). It does NOT compute risk measures and applies no business-day adjustment. The same 11,444 rows were run through each Rust binary (15 alternating runs; Python 5 runs):

| Implementation | Time for 11,444 bonds (median) | Speedup vs Python |
|---|---|---|
| Python baseline (1 core) | 358.6 ms [356.2-360.5] | 1x |
| Rust original, 1 thread / 32 threads | 19.2 ms / 4.44 ms | 18.7x / 81x |
| Rust pass 1, 1 thread / 32 threads | 8.14 ms / 1.05 ms | 44x / 342x |
| **Rust final, 1 thread / 32 threads** | **6.70 ms / 0.89 ms** | **54x / 403x** |

The Rust side does strictly more work per bond (full risk set: Macaulay/modified duration, convexity, DV01, elasticity; business-day-adjusted pay dates), so the speedup is conservative on that axis. One bias favours Rust: Rust pricing time excludes CSV parsing, while the Python timed loop includes ISO-date and float string parsing of each row. Reported speedups are for pricing compute only, not end-to-end wall time. At ~1 ms the 32-thread figure is mostly rayon start-up.

Correctness cross-check (earlier run): on unadjusted-BDC semiannual yield-quoted rows, Python and Rust clean prices match to ~1e-11 per 100 (median); they differ by up to ~0.04 per 100 only on bonds with month-end maturities, where the engine applies its end-of-month rule and the baseline does not.

## Head-to-head against another engine, QuantLib convention (2026-12-06, AC power, High performance plan)

Compared with `Woundrite/Yubi_Bond-Pricing-Engine` (branch `improve`, commit `24ea4fa`, its own release profile, built with `cargo build --release --locked`) on the same generated bonds (`bench/gen_data.py`, converted to its JSON input). This engine ran with `--yield-convention quantlib` (the CLI default). Whole-process timings alternate the two programs run by run after a warm-up (7 runs at 10k, 5 at 100k, median [min-max]); "pricing only" for the other engine is `PricingEngine::price_batch` timed in-process by a small harness added locally (its JSON parse, 0.14 s per 100k rows, is excluded; its CLI writes every cash flow as pretty JSON, 1.6 GB per 100k rows).

| Rows | Threads | This engine, whole run | Other engine, whole run | Ratio | Peak memory (this / other) |
|---|---|---|---|---|---|
| 10k | 1 | 30.6 ms [29.5-31.2] | 583 ms [578-588] | 19x | 9 / 314 MiB |
| 10k | 32 | 16.3 ms [15.5-17.9] | 397 ms [386-400] | 24x | 23 / 344 MiB |
| 100k | 1 | 225 ms [225-227] | 5,708 ms [5,702-5,725] | 25x | 36 / 2,544 MiB |
| 100k | 8 | 52.7 ms [51.5-53.5] | 3,882 ms [3,840-3,919] | 74x | 29 / 2,579 MiB |
| 100k | 32 | 44.0 ms [41.4-48.2] | 3,954 ms [3,914-4,062] | 90x | 59 / 2,658 MiB |

| Rows | Threads | This engine, pricing only | Other engine, pricing only | Ratio |
|---|---|---|---|---|
| 100k | 1 | 151 ms [150-154] | 2,313 ms [2,286-2,325] | 15x |
| 100k | 32 | 11.4 ms [11.0-11.7] | 336 ms [275-381] | 30x |
| 1M | 1 | 1,495 ms [1,485-1,507] | 23.3 s [22.9-23.3] | 16x |
| 1M | 8 | 220 ms [218-222] | 4.05 s [3.96-4.29] | 18x |
| 1M | 32 | 110 ms [109-112] | 4.03 s [2.82-4.51] | 36x |

The other engine's 1M-row whole run is not shown (about 16 GB of JSON output).

### Cost of the QuantLib convention (this engine, pricing only, AC power)

| Rows | Threads | `street` | `quantlib` |
|---|---|---|---|
| 100k | 1 | 96 ms | 151 ms |
| 100k | 32 | 7.8 ms | 14.8 ms |
| 1M | 1 | 958 ms (1.04M bonds/s) | 1,476 ms (0.68M bonds/s) |
| 1M | 32 | 70 ms | 113 ms |

QuantLib mode needs one `exp` per flow instead of one running multiplication. Demand analysis (`demand`, 100k bonds, 32 threads, four shocks, finite-difference check and clearing solve per bond): 41 ms.

### Correctness against QuantLib 1.44

500 seeded fixed-rate bonds (`tests/golden/quantlib_golden.csv`, generated with QuantLib 1.44 by the other repository's `scripts/gen_golden.py`): in `quantlib` mode all 500 match on clean price, accrued, modified duration (within 1e-6) and convexity (within 1e-4); the largest observed error is 5e-11. In `street` mode 249 of 500 match (ACT/360, ACT/365F and ACT/ACT ISDA differ by convention). Against the other engine on the 100k set, bonds with no business-day adjustment agree on 99.6% of rows; adjusted bonds differ because this engine discounts from adjusted pay dates and the other from unadjusted period ends.

## What changed

### Pass 1

- **CSV parsing.** Collecting a `StringRecord` per row cost ~55 ms of allocation per 100k rows. The reader now splits the body at line ends into chunks (only when the body has no quote characters, so no field can span lines; otherwise one chunk), and tokenizes and parses chunks in parallel with one reused `ByteRecord` each. Row order and row-numbered errors are unchanged (tested against the single-chunk path).
- **Schedule building.** Grid dates are generated in month space, the list of end dates is gone, and only the first period walks quasi-periods. Later periods take their reference period straight from the previous end date.
- **Settled flows skipped (batch path).** Flows whose period end and pay date are both on or before settle are never materialized; pricing maps indices back onto the full schedule with an offset. `build_schedule` itself still returns the full schedule.
- **One pricing pass per bond.** A single `analytics` call returns clean, dirty, accrued, yield, risk and elasticity, bitwise identical to the separate public functions (property-tested on 2000 random bonds, both quote types, with holidays). The yield solver no longer computes the unused second derivative.
- **Allocation.** The CLI uses mimalloc and moves bond ids into results instead of copying them.

### Pass 2

- **Incremental date grid.** The schedule walks its coupon grid forward with a running year, month and Jan-1 day number and a month-length table: no division and no date→civil conversion per flow. ACT/ACT ISDA fractions and Modified Following month checks use the year and month the grid already knows. Debug builds assert every fast path against the original function; the whole test suite and a 100k-bond run with holidays pass with those assertions on.
- **Day→date conversion.** `Date::ymd` uses the Neri-Schneider algorithm (multiplications and shifts only; 6.5 → 1.8 ns per call), falling back to Hinnant's for dates beyond about ±600,000 years. A unit test compares the two on every one of the ~1.07 billion days in the fast range.
- **Exact fast number formatting.** Output numbers (`{:.10}`) are formatted from the exact binary value with integer arithmetic (round half to even, sign kept on negative zero), 3.5x faster than `core::fmt`. It matched std on 229.6 million values (ties, values next to decimal carries, random bit patterns over all exponents, subnormals); a unit test keeps a smaller version of that check.
- **Allocation-free parsing of enums.** Frequency, day count and business-day convention are matched in place instead of through lowercased copies: 3-4 fewer allocations per row. Accepted spellings are unchanged.
- **Streaming CLI.** The CLI reads the file once at its known size. A worker thread then takes batches of chunks through parse → price → format, each step in parallel, while the main thread writes the previous batch. The old single-threaded split/reassemble of rows is gone, writing overlaps computation, and memory is reused batch to batch. The library API (`read_requests`, `price_batch`, `write_results`) is unchanged; new pieces are `RequestChunks`, `parse_requests_chunked`, `format_results`, `write_result_chunks` and `price_one_owned`.

## Findings / hot spots (after)

- Single-threaded, schedule building is still the larger share of compute, but it is ~4x cheaper than originally. A cache for identical term sheets would help only when bonds are re-priced repeatedly (scenario/risk ladders).
- At 1M rows the critical path is now reading the input (~26 ms), then streamed parse/price/format, with the result-file write overlapped. At 100k rows / 32 threads the whole run is ~33 ms, about 13 ms of which is process start-up (the 10k run takes 13.7 ms in total).
- Parsing still stops scaling past 8-16 threads on this hybrid CPU (memory and allocation bound); a binary or columnar input format would remove most of it.
- Small batches still under-use the machine: price_batch at 1k bonds is ~3.6M/s versus ~10.7M/s at 100k (criterion).
- Not done: profile-guided optimization (needs the `llvm-tools` rustup component, not installed here). `make build-native` builds with `-C target-cpu=native` for the local machine; it is not used for any number above.

## Methodology and caveats

- Criterion benchmarks use `black_box` on inputs, weekends-only calendar, settle 2026-12-09; the batch benchmarks use `iter_batched` with `PerIteration` and a pre-built request vector, so only `price_batch` is timed.
- CLI figures come from the binary's own timer plus an external wall-clock (Python `perf_counter` around `subprocess`), with the binaries alternating run by run after a warm-up; 5-15 runs per configuration (see tables).
- Python baseline is single-threaded CPython 3.14 with no numpy/JIT; a numpy-vectorized or Numba implementation would be considerably faster than this naive loop and would narrow the gap. The speedup figure compares against deliberately straightforward code.
- The Python baseline uses simplified conventions (no calendars, no end-of-month rule, ACT/ACT as actual/actual-in-period) and covers ~11% of the generated rows; no speedup is claimed for the other ~89% of rows.
- Results are from one machine with a hybrid CPU under normal desktop load; absolute numbers will vary, ratios are more portable.
- Reproduce with the commands in `bench/README.md`.

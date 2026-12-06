# Yubi Challenge: Problem 1 – High-Precision Bond Pricing Engine

A deterministic, high-throughput fixed-income pricing engine in Rust. It builds cash-flow
schedules from term-sheet conventions and computes accrued interest, clean/dirty price, yield to
maturity and risk (Macaulay/modified duration, convexity, DV01, price-yield elasticity).

## One-command run

```
make run                 # builds release binary and prices data/sample_bonds.csv
```

Alternatives (no `make` needed):

```
cargo run --release --locked -- demo        # bundled sample data, zero arguments
docker build -t bond-engine . && docker run --rm bond-engine
```

The demo prices the 17 sample rows in a few milliseconds (one row is a deliberately invalid bond
to show per-row error isolation).

## Commands

| Command | Purpose |
|---|---|
| `bond-engine price --input F.csv [--holidays H.txt] [--output O.csv] [--threads N]` | Batch price a CSV; CSV to stdout or `--output`, summary to stderr |
| `bond-engine demo` | Price the bundled sample data |
| `make test` | Full test suite (unit, property-based, adversarial) |
| `make bench` | Criterion benchmarks |
| `make build-native` | Optional build tuned for this machine's CPU (`-C target-cpu=native`; not portable) |

Input columns: `id,face,coupon_rate,issue_date,maturity_date,frequency,day_count,bdc,settle_date,quote_type,quote_value`
plus optional `first_coupon` and `amortization` (`date:frac;date:frac`). Yields and coupon rates are
decimals (0.0725 = 7.25%). Prices are per 100 of original face. See `data/sample_bonds.csv`.

## Architecture / execution flow

```
CSV --io(parallel chunks)--> PricingRequest --batch(rayon par_iter)--> schedule --> pricing --> PricingResult --io--> CSV
      (the CLI streams batches of chunks through parse -> price -> format while writing the previous batch)
                                                       |             |
                                              date/daycount/calendar |
                                                              yield solver (safeguarded Newton)
```

| Module | Responsibility |
|---|---|
| `date` | Epoch-day civil dates (Hinnant algorithms), month arithmetic |
| `daycount` | 30/360 US, 30E/360, ACT/360, ACT/365F, ACT/ACT ISDA, ACT/ACT ICMA |
| `calendar` | Weekend + data-supplied holidays; Following / Modified Following / Preceding |
| `schedule` | Bond definition, validation, backward schedule generation, stubs, amortization |
| `pricing` | Dirty/clean price, accrued, yield solver, analytic risk; the batch gets all of them from one fused pass |
| `batch` | Parallel batch pricing, per-row error isolation, deterministic order |
| `io` | CSV reader (line-aligned chunks parsed in parallel, streamable via `RequestChunks`), exact fast CSV writer, holiday file reader |

Holidays are data (`--holidays`), never hardcoded in the engine. `data/holidays_in.txt` is
illustrative only.

## Reproducibility

`Cargo.lock` is committed and every build uses `--locked`; the Docker image pins the Rust toolchain
tag. Results are bitwise identical across runs and thread counts (tested).

## Tests and benchmarks

`make test` runs unit tests plus property-based invariants (proptest, fixed seeds) and adversarial
cases. See `BENCHMARKS.md` for methodology and measured numbers, and `SUBMISSION.md` for the
write-up.

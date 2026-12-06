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
| `bond-engine price ... --curve C.csv` | Same, plus `quote_type = z_spread` rows priced off a zero curve |
| `bond-engine demand --input F.csv --elasticity -3 --base-demand 1e6 [--offering 1.5e6]` | Demand, price/yield elasticity and clearing yield per bond |
| `bond-engine calibrate --bids B.csv` | Fit an isoelastic demand curve to bids |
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

## Market data: zero curve

`--curve data/sample_curve.csv` (`tenor_years,zero_rate`, continuously compounded decimals) lets a row carry
`quote_type = z_spread` with `quote_value` = spread over the curve (0.003 = 30 bp). Discount factors are
log-linear between nodes and flat-extrapolated; each flow is discounted at `DF(t) exp(-z t)` with `t` in ACT/365F
from settlement. The curve price is converted to a clean price and then priced like any other quote, so
yield and risk come out of the same analytics. Example: `data/sample_curve_bonds.csv`. A z-spread row without
`--curve` fails that row only.

## Investor demand and price elasticity of demand

`bond-engine demand` attaches a demand model to every bond and reports (per bond, CSV):

* `price_elasticity` = (P/Q) dQ/dP, `yield_semi_elasticity_per_bp` = (1/Q) dQ/dy_bp, `dq_dp` (notional per +1.00 price);
* `fd_price_elasticity` / `fd_abs_error`: a central finite-difference check of the analytic value;
* `demand_change_Xbp`, `arc_elasticity_Xbp` for each yield shock in `--shocks` (default -25,-10,10,25);
* with `--offering S`: the clearing yield, price, demand and proceeds where demand equals the offered size.

Models: `--model isoelastic --elasticity -3 --base-demand 1e6` (`Q = Q0 (P/P0)^eps`, `Q0` at the quoted price)
and `--model logistic --max-demand 5e6 --midpoint-yield 0.07 --steepness 1.5` (demand rises with yield).
`dP/dy` comes from the pricing engine, so the elasticity reflects the bond's own duration/convexity.
`bond-engine calibrate --bids data/sample_bids.csv` fits `eps` by log-log OLS (reports R^2).
Tests: `tests/curve_demand.rs` (exact isoelastic elasticity, finite-difference parity, law of demand,
clearing equals offering, calibration recovery, invalid input).

## Yield conventions

`--yield-convention quantlib` (CLI default) matches QuantLib's `InterestRate(y, dc, Compounded, f)`: each flow
is discounted at `(1 + y/f)^-(f * yearfraction)` accumulated pay date to pay date, the first flow over the
remaining part of its period, and 30/360 coupons use the day-count fraction of each period.
`tests/quantlib_parity.rs` checks all 500 seeded QuantLib 1.44 reference bonds (every frequency, six day
counts, short and long front stubs, month-end schedules): clean price, accrued and modified duration
within 1e-6, convexity within 1e-4 (observed worst error 5e-11).
`--yield-convention street` discounts by regular coupon periods (Excel / SIFMA style). It differs from
QuantLib on ACT/360, ACT/365F and ACT/ACT ISDA bonds. The library API itself defaults to `street`
(`pricing::set_yield_convention` selects), which the older unit tests assume.
QuantLib mode is about 1.5x slower on pricing (about 0.68M bonds/s per thread instead of 1.04M).

## Reproducibility

`Cargo.lock` is committed and every build uses `--locked`; the Docker image pins the Rust toolchain
tag. Results are bitwise identical across runs and thread counts (tested).

## Tests and benchmarks

`make test` runs unit tests plus property-based invariants (proptest, fixed seeds) and adversarial
cases. See `BENCHMARKS.md` for methodology and measured numbers, and `SUBMISSION.md` for the
write-up.

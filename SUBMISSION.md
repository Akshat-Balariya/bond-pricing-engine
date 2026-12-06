# SUBMISSION

**Submission Header:** Problem 1 – High-Precision Bond Pricing Engine
**Candidate Name:** Akshat Balariya
**Institution & Roll Identifier:** VIT Bhopal University | 23BCE11100
**GitHub Repository Link:** https://github.com/Akshat-Balariya/bond-pricing-engine
**Target Commit Hash:** 65705912a842f94ea9701ddc24233343c0993abb

## 1. Problem Definition
Price fixed-income instruments deterministically and fast. From term sheets (coupon, frequency, day count, business-day rule, stubs, amortization), market data (a zero curve) and a settlement date, produce schedules, accrued interest, clean/dirty price, yield, risk, and the **price elasticity of investor demand**: how the notional an issuer can place changes with the offer price, and the yield at which an offering clears.

## 2. Solution Approach with usecase
1. Load bonds (CSV) quoted by yield, clean price or z-spread over a zero curve (`--curve`).
2. Invalid rows become error rows; the rest are priced in parallel, in input order.
3. `demand` attaches a demand model, reports elasticities, yield shocks, a finite-difference check, and solves for the clearing yield of an offering.

Trade-offs: `f64` with tested tolerances rather than decimals (speed; QuantLib itself uses doubles); holidays and curves are data; parallelism across bonds. Discounting defaults to QuantLib's convention (verified); the Excel/SIFMA "street" convention remains selectable.

## 3. User Interface
CLI: `price`, `demand`, `calibrate`, `demo`; `make run`, `make run-demand`, or `docker run` (the image runs `demo`: pricing, curve pricing, fitted demand).

## 4. System Architecture & Technical Approach
Yield pricing: P = (100/face) Σ CF_k (1+y/f)^-e_k. QuantLib mode takes e_k = f·yearfraction(pay_{k-1}, pay_k) accumulated from settlement, the first flow over the remaining part of its period (30/360 is not additive at month ends); 30/360 coupons use each period's fraction. Price, dP/dy and d²P/dy² come from one pass (duration, convexity, DV01 analytic). Yield: safeguarded Newton (bisection fallback).

Curve: log-linear discount factors, flat extrapolation; z-spread by bisection.

Demand: isoelastic Q = Q0(P/P0)^ε or logistic in yield. With dP/dy from the pricing engine, ε_P = (P/Q)(dQ/dy)/(dP/dy) and semi-elasticity (1/Q)dQ/dy_bp, so each bond's own duration and convexity enter. Clearing yield: bisection on Q(y) = size. Bids calibrate ε by log-log OLS.

## 5. Invariants, Concurrency & Edge Conditions
- **External:** all 500 seeded QuantLib 1.44 bonds (four frequencies, six day counts, stubs, month-ends) match clean, accrued, duration to 1e-6 and convexity to 1e-4 (worst error 5e-11).
- **Pricing:** price strictly decreasing and convex in yield; yield(price(y)) = y; clean + accrued = dirty; par on coupon dates; DV01/convexity equal bump-and-reprice; schedules sum to face; face-scale invariance; bitwise-identical results across threads and runs.
- **Curve and demand:** z-spread round trip to 1e-11; price falls as spread rises; isoelastic ε recovered exactly; analytic vs finite-difference elasticity <1e-5; law of demand (dQ/dP < 0); clearing demand equals offering and clearing yield rises with size; calibration recovers ε; invalid models, quotes and bids rejected.
- **Adversarial:** settlement on coupon/issue/maturity dates, Feb 29, month-ends, ±extreme yields, NaN/inf, 4000 random garbage bonds, 1-day to 50-year bonds. Nothing panics; 138 tests.

## 6. Empirical Benchmarks & Performance Metrics
i9-14900HX (32 threads), Windows 11, rustc 1.100.1, fat LTO, AC power; 100k–1M seeded bonds (`BENCHMARKS.md`).
- QuantLib mode: 0.68M bonds/s on 1 thread, ~9M/s on 32 (pricing only); whole 100k-row run 44 ms; 36�59 MiB peak. `street` mode is ~1.5× faster.
- Demand analysis, 100k bonds: 41 ms (32 threads).
- Versus an independent engine (same data): 15–36× faster pricing, 19–90× faster end to end, ~50× less memory (medians of 5–7 alternating runs; ranges in `BENCHMARKS.md`).
Caveat: laptop, not isolated.

## 7. Trade-Off Analysis & Scalability Limits
QuantLib mode costs an `exp` per flow versus one multiply (1.5×); exact parity was worth it. At 10× scale input parsing dominates (memory-bound past 8–16 threads): use a binary/Arrow input or a service. Schedule building dominates compute (cache identical terms for scenario ladders). Not modelled: floating-rate, callable and step-up bonds; the demand model is a stylised curve, not an order book; the convention is a process-wide setting.

## 8. AI Assistance Audit Log
Tools: Claude Code (Sonnet 5.5, Opus 5.5), with parallel subagents on frozen module signatures.

Flawed AI output caught by tests or reference data:
- Front stub discounted as a full period (property test vs reference pricer).
- Plain Newton diverged on steep prices; replaced by a bracketed hybrid.
- Settlement after a Preceding-adjusted final payment priced 0; garbage dates requested billions of periods.
- Month-end rule created spurious 1-day stubs.
- **QuantLib parity:** the first QuantLib mode matched 485/500. Flat `rate/f` 30/360 coupons ignored February; discounting the first flow settle→pay differs from QuantLib's (whole period − accrued) at month ends. Both found by diffing the reference file by day count and fixed (500/500).
- Benchmark data quoted prices per 1000 face; a test wrongly assumed par at issue for ACT/360.

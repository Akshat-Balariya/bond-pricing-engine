# SUBMISSION

**Submission Header:** Problem 1 – High-Precision Bond Pricing Engine
**Candidate Name:** Akshat Balariya
**Institution & Roll Identifier:** VIT Bhopal University | 23BCE11100
**GitHub Repository Link:** https://github.com/Akshat-Balariya/bond-pricing-engine
**Target Commit Hash:** 4a7ceb39a482758138b3fdc8281898a6d734bd10

## 1. Problem Definition
Price fixed-income instruments deterministically and fast: from a term sheet (coupon, frequency, day count, business-day rule, stubs, amortization) and a settlement date, produce the cash-flow schedule, accrued interest, clean/dirty price, yield to maturity, and risk (duration, convexity, DV01, price-yield elasticity). "Price elasticity of demand" is ambiguous in the brief; I interpret it as price sensitivity to yield, d ln P / d ln(1+y/f).

## 2. Solution Approach with usecase
1. User supplies a CSV of bonds (quoted by yield or clean price) and an optional holiday file.
2. Each row is validated; invalid rows become error rows, never a crash.
3. A schedule is built backward from maturity, then priced (yield to price) or solved (price to yield), with risk in one pass.
4. Results are written in input order.

Trade-offs: `f64` with documented tolerances rather than decimals (speed; quotes are rounded anyway); holidays are data, not code; parallelism across bonds, not within one.

## 3. User Interface
CLI only: `bond-engine price --input F.csv [--holidays H] [--threads N]`, and `bond-engine demo` (zero-argument run on bundled data).

## 4. System Architecture & Technical Approach
Street formula, per 100 of original face, y compounded at coupon frequency f:
P_dirty = (100/face) · Σ_k CF_k · (1+y/f)^-(w+k), where w is the fraction of the current period remaining. Accrued uses the period's own day count; clean = dirty − accrued. Price, dP/dy and d²P/dy² come from one pass, giving Macaulay, modified duration, convexity, and DV01 analytically.

Choices: epoch-day dates (Hinnant); discount factors by one `powf` then repeated multiplication (no `powf` in the loop, no allocation); a safeguarded Newton (`rtsafe`: Newton with bisection fallback in a shrinking bracket) for yield; rayon `par_iter` over bonds; Rust for no GC and a pinned `Cargo.lock`.

## 5. Invariants, Concurrency & Edge Conditions
Invariants (property tests, fixed seeds, 2000 cases each): price strictly decreasing and convex in yield; yield(price(y)) = y to 1e-9; clean + accrued = dirty; par on a coupon date (30/360, ICMA); agreement with an independent slow reference pricer to 1e-9; DV01 and convexity match bump-and-reprice; schedule principal sums to face and periods are contiguous; price per 100 is invariant under face scaling; results are bitwise identical across thread counts and runs.

Adversarial cases: settlement around coupon/issue/maturity dates; Feb 29 and month-end rolls; 1100-day holiday runs; yields −50% and +1000%; NaN/inf inputs; 4000 random garbage bonds; 1-day and 50-year bonds. No input panics.

## 6. Empirical Benchmarks & Performance Metrics
Environment: i9-14900HX (32 threads), Windows 11, rustc 1.100.1, release with fat LTO, AC power; settle 2026-12-09, weekends-only calendar, 100k generated bonds (seeded; details in `BENCHMARKS.md`).
- 10y semiannual: schedule build 0.24 µs, price evaluation 38 ns, yield solve 264 ns, risk 54 ns.
- Batch of 100k bonds: ~1.04M bonds/s on 1 thread, ~15M bonds/s on 32 threads (pricing only); whole CLI run ~0.033 s (3.9x faster than before the performance work); 1M bonds in ~0.21 s end to end (5.2x) with peak memory 223 MiB (was 538).
- Versus naive CPython on the 11% of rows it supports: ~54× (1 thread), ~403× (32 threads), compute only; unvectorized Python overstates a numpy comparison.
Caveat: laptop, not isolated; 32-thread runs vary by ~4% (coefficient of variation).

## 7. Trade-Off Analysis & Scalability Limits
Bottlenecks at 10× scale: reading and parsing the input now set the pace (the CLI streams parse → price → format in parallel and overlaps the output write; parsing is memory-bound past 8-16 threads; next: a binary/Arrow input or a long-lived service); schedule build still dominates compute (fix: cache schedules for identical terms in scenario/risk ladders); rayon wake-up overhead hurts small batches. Not modelled: record dates, floating-rate and callable bonds.

## 8. AI Assistance Audit Log
Tools: Claude Code with Claude Sonnet 5.5 (lead and simpler modules) and Claude Opus (audit and fixes), orchestrated as parallel subagents with frozen module signatures.

Flawed AI output found by testing and review:
- **Stub discounting:** a 1-day front stub was discounted as a full period, because the remaining fraction used the shortened period length. Found by property tests against an independent reference; fixed to use the regular reference period (the test encoding the wrong assumption was corrected).
- **Solver:** plain Newton failed to converge on valid steep-curve prices (a 25-year, 49.7% quarterly bond). Replaced by a bracketed hybrid.
- **Silent zero price:** settlement after a Preceding-adjusted final payment returned 0. Now an error.
- **Unbounded input:** garbage dates requested billions of coupon periods. Added size limits.
- **Payment lag:** pending/early-paid coupons were mispriced (clean price jumped). Fixed with ex-coupon accrual.
- **Month-end rule:** applied whenever maturity was month-end, creating spurious 1-day stubs. Restricted to month-end anchors.
- **30/360 fraction:** days-to-coupon could be 178 or 179; fixed to E = 360/f, verified against Microsoft's PRICE example (94.63436162).
- **Data/tests:** benchmark data quoted prices per 1000 face; a test wrongly expected par at issue for ACT/360.

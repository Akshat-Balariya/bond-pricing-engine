# Benchmark tooling

- `gen_data.py [N] [out]` - deterministic (seed fixed, stdlib only) CSV generator in the `data/sample_bonds.csv` format. Default N=100000, writes to stdout unless `out` is given. Mix: annual/semiannual/quarterly/monthly/zero-coupon, six day counts, four business-day conventions, 1-30y maturities, 0-14% coupons, 3-15% yields, ~20% clean-price quotes.
- `baseline.py <csv> [max_rows]` - naive pure-Python pricer (30/360 semiannual and ACT/ACT annual coupon bonds only; yield->price and price->yield by bisection) for an honest speed comparison.
- `../benches/pricing.rs` - criterion micro/throughput benchmarks (`cargo bench`).

Reproduce (see `../BENCHMARKS.md` for results):

    python bench/gen_data.py 100000 bonds_100k.csv
    cargo build --release
    target/release/bond-engine price --input bonds_100k.csv --output out.csv --threads 1
    target/release/bond-engine price --input bonds_100k.csv --output out.csv
    python bench/baseline.py bonds_100k.csv
    cargo bench

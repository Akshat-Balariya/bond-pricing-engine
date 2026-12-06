use bond_engine::batch::{price_batch, PricingRequest, QuoteInput};
use bond_engine::calendar::{BusinessDayConv, Calendar};
use bond_engine::date::Date;
use bond_engine::daycount::DayCount;
use bond_engine::pricing::{
    clean_price_from_yield, dirty_price_from_yield, risk, yield_from_clean_price,
};
use bond_engine::schedule::{build_schedule, Bond, Frequency};
use criterion::{black_box, criterion_group, criterion_main, BatchSize, BenchmarkId, Criterion, Throughput};
use std::time::Duration;

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo + 1)
    }
    fn unit(&mut self) -> f64 {
        (self.next() as f64) / ((1u64 << 31) as f64)
    }
}

fn settle() -> Date {
    Date::from_ymd(2026, 12, 9).unwrap()
}

/// Generate `n` valid requests: mixed freq/day-count/bdc, 1-30y maturities, 0-14% coupons,
/// 3-15% yields, ~20% clean-price quotes (derived from the engine so they are solvable), ~8% zero.
fn gen_requests(n: usize, cal: &Calendar) -> Vec<PricingRequest> {
    let mut r = Lcg(0x5EED_1234_ABCD);
    let freqs = [Frequency::Annual, Frequency::SemiAnnual, Frequency::SemiAnnual, Frequency::Quarterly, Frequency::Monthly];
    let dcs = [DayCount::Thirty360US, DayCount::Thirty360E, DayCount::Act360, DayCount::Act365F, DayCount::ActActISDA, DayCount::ActActICMA];
    let bdcs = [BusinessDayConv::Following, BusinessDayConv::ModifiedFollowing, BusinessDayConv::Preceding, BusinessDayConv::Unadjusted];
    let s = settle();
    (0..n)
        .map(|i| {
            let ttm_days = r.range(366, 30 * 365) as i32;
            let maturity = s.add_days(ttm_days);
            let years_back = (ttm_days / 365 + 1 + r.range(0, 4) as i32) * 12;
            let mut issue = maturity.add_months(-years_back);
            if issue >= s {
                issue = issue.add_months(-12);
            }
            let zero = r.unit() < 0.08;
            let (freq, coupon, dc) = if zero {
                (Frequency::AtMaturity, 0.0, DayCount::Act365F)
            } else {
                (freqs[r.range(0, 4) as usize], (r.unit() * 0.14 * 1e4).round() / 1e4, dcs[r.range(0, 5) as usize])
            };
            let bond = Bond {
                id: format!("B{i:07}"),
                face: 100.0,
                coupon_rate: coupon,
                issue_date: issue,
                maturity,
                freq,
                day_count: dc,
                bdc: bdcs[r.range(0, 3) as usize],
                first_coupon: None,
                amortization: Vec::new(),
            };
            let y = 0.03 + r.unit() * 0.12;
            let clean_quote = !zero && r.unit() < 0.2;
            let input = if clean_quote {
                let sch = build_schedule(&bond, cal).expect("valid bond");
                QuoteInput::CleanPrice(clean_price_from_yield(&bond, &sch, s, y))
            } else {
                QuoteInput::Yield(y)
            };
            PricingRequest { bond, settle: s, input }
        })
        .collect()
}

fn bench_all(c: &mut Criterion) {
    let cal = Calendar::weekends_only();
    let s = settle();
    // Representative 10y semiannual 30/360 coupon bond
    let bond = Bond {
        id: "REF".into(),
        face: 100.0,
        coupon_rate: 0.0725,
        issue_date: Date::from_ymd(2023, 3, 15).unwrap(),
        maturity: Date::from_ymd(2036, 3, 15).unwrap(),
        freq: Frequency::SemiAnnual,
        day_count: DayCount::Thirty360US,
        bdc: BusinessDayConv::ModifiedFollowing,
        first_coupon: None,
        amortization: Vec::new(),
    };
    let sched = build_schedule(&bond, &cal).unwrap();
    let clean = clean_price_from_yield(&bond, &sched, s, 0.068);

    // 30y monthly bond: worst-case schedule length (360 flows)
    let long = Bond {
        freq: Frequency::Monthly,
        maturity: Date::from_ymd(2056, 12, 15).unwrap(),
        issue_date: Date::from_ymd(2026, 12, 15).unwrap().add_months(-12),
        ..bond.clone()
    };
    let long_sched = build_schedule(&long, &cal).unwrap();

    let mut g = c.benchmark_group("single");
    g.sample_size(30).warm_up_time(Duration::from_millis(300)).measurement_time(Duration::from_secs(1));
    g.bench_function("schedule_build_10y_semi", |b| b.iter(|| build_schedule(black_box(&bond), &cal).unwrap()));
    g.bench_function("schedule_build_30y_monthly", |b| b.iter(|| build_schedule(black_box(&long), &cal).unwrap()));
    g.bench_function("dirty_price_from_yield_10y_semi", |b| {
        b.iter(|| dirty_price_from_yield(black_box(&bond), &sched, s, black_box(0.068)))
    });
    g.bench_function("dirty_price_from_yield_30y_monthly", |b| {
        b.iter(|| dirty_price_from_yield(black_box(&long), &long_sched, s, black_box(0.068)))
    });
    g.bench_function("yield_from_clean_price_10y_semi", |b| {
        b.iter(|| yield_from_clean_price(black_box(&bond), &sched, s, black_box(clean)).unwrap())
    });
    g.bench_function("risk_10y_semi", |b| b.iter(|| risk(black_box(&bond), &sched, s, black_box(0.068))));
    g.finish();

    let mut g = c.benchmark_group("price_batch");
    g.sample_size(10).warm_up_time(Duration::from_millis(300)).measurement_time(Duration::from_secs(2));
    for &n in &[1_000usize, 10_000, 100_000] {
        let reqs = gen_requests(n, &cal);
        g.throughput(Throughput::Elements(n as u64));
        g.bench_with_input(BenchmarkId::from_parameter(n), &reqs, |b, reqs| {
            b.iter_batched(|| (), |_| price_batch(black_box(reqs), &cal), BatchSize::PerIteration)
        });
    }
    g.finish();
}

criterion_group!(benches, bench_all);
criterion_main!(benches);

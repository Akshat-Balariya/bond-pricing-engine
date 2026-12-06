#!/usr/bin/env python3
"""Deterministic bond CSV generator (stdlib only, fixed seed).

Usage: python gen_data.py [N=100000] [out=-]   (writes CSV to stdout if out is '-')
Format matches data/sample_bonds.csv. All rows are valid for the engine:
issue < settle < maturity, zero-coupon rows use frequency 'zero' with coupon 0.
Issue dates are whole years before maturity so coupon dates align with the issue date.
"""
import sys, random, calendar
from datetime import date, timedelta

SETTLE = date(2026, 12, 9)
FREQS = [("annual", 1), ("semiannual", 2), ("quarterly", 4), ("monthly", 12)]
FREQ_W = [25, 50, 17, 8]
DCS = ["30/360", "30E/360", "ACT/360", "ACT/365F", "ACT/ACT", "ACT/ACT ICMA"]
BDCS = ["following", "modified_following", "preceding", "unadjusted"]


def add_years(d, k):
    y = d.year + k
    return date(y, d.month, min(d.day, calendar.monthrange(y, d.month)[1]))


def approx_clean(c, y, ttm, f):
    n = max(1, int(ttm * f + 0.999999))
    r = y / f
    pv = sum((100 * c / f) / (1 + r) ** i for i in range(1, n + 1)) + 100 / (1 + r) ** n
    return pv


def main():
    n = int(sys.argv[1]) if len(sys.argv) > 1 else 100000
    out = sys.argv[2] if len(sys.argv) > 2 else "-"
    rng = random.Random(20261209)
    fh = sys.stdout if out == "-" else open(out, "w", newline="")
    fh.write("id,face,coupon_rate,issue_date,maturity_date,frequency,day_count,bdc,settle_date,"
             "quote_type,quote_value,first_coupon,amortization\n")
    for i in range(n):
        ttm_days = rng.randint(366, 30 * 365)
        mat = SETTLE + timedelta(days=ttm_days)
        ttm = ttm_days / 365.25
        zero = rng.random() < 0.08
        if zero:
            fname, f = "zero", 0
            coupon = 0.0
            dc = rng.choice(["ACT/365F", "ACT/360", "30/360"])
        else:
            fname, f = rng.choices(FREQS, FREQ_W)[0]
            coupon = round(rng.uniform(0.0, 0.14), 4)
            dc = rng.choice(DCS)
        # issue: whole years before maturity, strictly before settle, at most ~5y before settle
        k = int(ttm) + 1 + rng.randint(0, 4)
        issue = add_years(mat, -k)
        if issue >= SETTLE:
            issue = add_years(issue, -1)
        y = round(rng.uniform(0.03, 0.15), 4)
        if not zero and rng.random() < 0.2:
            qt = "clean_price"
            qv = min(250.0, max(30.0, round(approx_clean(coupon, y, ttm, f), 2)))
        else:
            qt, qv = "yield", y
        face = rng.choice([100, 1000, 100000])
        fh.write(f"B{i:06d},{face},{coupon:.4f},{issue.isoformat()},{mat.isoformat()},{fname},{dc},"
                 f"{rng.choice(BDCS)},{SETTLE.isoformat()},{qt},{qv},,\n")
    if fh is not sys.stdout:
        fh.close()


if __name__ == "__main__":
    main()

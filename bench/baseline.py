#!/usr/bin/env python3
"""Naive pure-Python baseline for comparison with the Rust engine.

Usage: python baseline.py <bonds.csv> [max_rows]

Reads the same CSV the engine consumes and prices ONLY the rows it supports:
  * frequency semiannual with day_count 30/360 (US bond basis), or
  * frequency annual with day_count ACT/ACT (simplified: actual days / actual days in the coupon period)
  * non-zero coupon, quote_type yield or clean_price.
Per supported bond it does the same core work as the engine's `price` for that bond, minus risk
measures: build coupon schedule backward from maturity, accrued interest, then either
price-from-yield (yield quotes) or yield-from-clean-price by bisection + Newton polish (price quotes).
It does NOT apply business-day adjustment or calendars, so results differ slightly from the engine.
"""
import sys, csv, time
from datetime import date

def pdate(s):
    return date(int(s[0:4]), int(s[5:7]), int(s[8:10]))

def add_months(d, n):
    import calendar
    m0 = d.year * 12 + (d.month - 1) + n
    y, m = divmod(m0, 12)
    m += 1
    return date(y, m, min(d.day, calendar.monthrange(y, m)[1]))

def d360(a, b):
    d1, d2 = a.day, b.day
    if d1 == 31: d1 = 30
    if d2 == 31 and d1 == 30: d2 = 30
    return 360 * (b.year - a.year) + 30 * (b.month - a.month) + (d2 - d1)

def schedule(maturity, settle, step):
    """Coupon dates after settle plus the previous coupon date (<= settle)."""
    dates = []
    k = 0
    d = maturity
    while d > settle:
        dates.append(d)
        k += 1
        d = add_months(maturity, -step * k)
    dates.reverse()
    return d, dates  # d = previous coupon date

def setup(row):
    f = 2 if row["frequency"] == "semiannual" else 1
    thirty = row["day_count"].upper() == "30/360"
    settle = pdate(row["settle_date"])
    mat = pdate(row["maturity_date"])
    prev, dates = schedule(mat, settle, 12 // f)
    c = float(row["face"]) * float(row["coupon_rate"]) / f
    face = float(row["face"])
    if thirty:
        w = d360(settle, dates[0]) / 180.0
        accr = c * d360(prev, settle) / 180.0
    else:
        w = (dates[0] - settle).days / (dates[0] - prev).days
        accr = c * (settle - prev).days / (dates[0] - prev).days
    return f, c, face, w, len(dates), accr

def dirty(f, c, face, w, n, y):
    v = 1.0 / (1.0 + y / f)
    pv = 0.0
    df = v ** w
    for i in range(n):
        pv += c * df
        df *= v
    pv += face * (df / v)
    return pv

def solve_yield(f, c, face, w, n, accr, clean):
    target = clean * face / 100.0 + accr
    lo, hi = -0.5, 1.0
    for _ in range(60):
        mid = 0.5 * (lo + hi)
        if dirty(f, c, face, w, n, mid) > target:
            lo = mid
        else:
            hi = mid
        if hi - lo < 1e-13:
            break
    return 0.5 * (lo + hi)

def main():
    path = sys.argv[1]
    limit = int(sys.argv[2]) if len(sys.argv) > 2 else None
    with open(path, newline="") as fh:
        rows = list(csv.DictReader(fh))
    if limit:
        rows = rows[:limit]
    total = len(rows)
    sup = []
    for r in rows:
        dc = r["day_count"].upper()
        fq = r["frequency"]
        if float(r["coupon_rate"]) > 0 and ((fq == "semiannual" and dc == "30/360") or (fq == "annual" and dc == "ACT/ACT")):
            sup.append(r)
    t0 = time.perf_counter()
    acc = 0.0
    for r in sup:
        f, c, face, w, n, accr = setup(r)
        q = float(r["quote_value"])
        if r["quote_type"] == "yield":
            acc += dirty(f, c, face, w, n, q) - accr
        else:
            acc += solve_yield(f, c, face, w, n, accr, q)
    dt = time.perf_counter() - t0
    print(f"python {sys.version.split()[0]}: rows read={total} supported={len(sup)} "
          f"time={dt*1e3:.1f} ms throughput={len(sup)/dt:.0f} bonds/sec (checksum {acc:.6f})")

if __name__ == "__main__":
    main()

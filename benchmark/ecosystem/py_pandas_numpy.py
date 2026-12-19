import math
import sys
import time

import numpy as np
import pandas as pd


def run_startup() -> None:
    print("ok")


def run_etl() -> None:
    t0 = time.perf_counter()
    n = 500_000
    idx = np.arange(n, dtype=np.int64)
    dept = (idx * 7 + 3) % 8
    region = (idx * 13 + 5) % 4
    price = 10.0 + ((idx * 17 + 11) % 200).astype(np.float64) * 1.25
    qty = 1 + (idx % 10)
    discount = ((idx * 3) % 20).astype(np.float64) * 0.01

    df = pd.DataFrame(
        {
            "dept": dept,
            "region": region,
            "price": price,
            "qty": qty,
            "discount": discount,
        },
        copy=False,
    )
    df["revenue"] = df["price"] * df["qty"] * (1.0 - df["discount"])
    filtered = df[(df["revenue"] > 250.0) & (df["qty"] >= 3)]
    agg = (
        filtered.groupby(["dept", "region"])["revenue"]
        .agg(["count", "sum", "mean", "max"])
        .sort_values("sum", ascending=False)
    )
    top_sum = float(agg["sum"].iloc[0])
    total_sum = float(agg["sum"].sum())
    ms = (time.perf_counter() - t0) * 1000.0
    print(f"COMPUTE_MS={ms:.3f} GROUPS={len(agg)} ROWS={len(filtered)} TOP_SUM={top_sum:.2f} TOTAL_SUM={total_sum:.2f}")


def run_numeric() -> None:
    t0 = time.perf_counter()
    n = 2_000_000
    idx = np.arange(n, dtype=np.int64)
    x = (idx % 1000).astype(np.float64) * 0.05
    y = ((idx * 7) % 1000).astype(np.float64) * 0.03
    z = 2.5 * x - 1.25 * y + 0.5
    m = z[z > 20.0]
    count = int(m.size)
    norm = float(math.sqrt(float(np.dot(m, m))))
    mean = float(m.mean())
    ms = (time.perf_counter() - t0) * 1000.0
    print(f"COMPUTE_MS={ms:.3f} COUNT={count} NORM={norm:.2f} MEAN={mean:.4f}")


def run_hybrid() -> None:
    t0 = time.perf_counter()
    n = 250_000
    buckets = [0] * n
    steps_arr = [0] * n
    scores = [0.0] * n
    for i in range(n):
        x = (i % 50_000) + 1
        steps = 0
        while x > 1 and steps < 500:
            if (x & 1) == 0:
                x >>= 1
            else:
                x = 3 * x + 1
            steps += 1
        buckets[i] = i & 15
        steps_arr[i] = steps
        scores[i] = steps * (1.0 + (i % 7) * 0.1)

    df = pd.DataFrame({"bucket": buckets, "steps": steps_arr, "score": scores})
    agg = df.groupby("bucket").agg(total=("score", "sum"), max_steps=("steps", "max"))
    max_steps = int(agg["max_steps"].max())
    total_score = float(agg["total"].sum())
    ms = (time.perf_counter() - t0) * 1000.0
    print(f"COMPUTE_MS={ms:.3f} BUCKETS={len(agg)} MAX_STEPS={max_steps} TOTAL_SCORE={total_score:.2f}")


def run_bulk_xfer() -> None:
    t0 = time.perf_counter()
    n = 1_000_000
    vals = (np.arange(n, dtype=np.int64) % 1000).astype(np.float64) * 0.25
    out = vals * 2.0 + 1.0
    total = float(out.sum())
    ms = (time.perf_counter() - t0) * 1000.0
    print(f"COMPUTE_MS={ms:.3f} LEN={len(out)} SUM={total:.2f}")


if __name__ == "__main__":
    mode = sys.argv[1] if len(sys.argv) > 1 else "startup"
    {
        "noop": run_startup,
        "startup": run_startup,
        "etl": run_etl,
        "numeric": run_numeric,
        "hybrid": run_hybrid,
        "bulk_xfer": run_bulk_xfer,
    }[mode]()

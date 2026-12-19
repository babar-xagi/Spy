import math
import sys
import time

import polars as pl


def run_startup() -> None:
    print("ok")


def run_etl() -> None:
    t0 = time.perf_counter()
    n = 500_000
    df = (
        pl.DataFrame({"i": pl.int_range(0, n, eager=True)})
        .lazy()
        .select(
            dept=((pl.col("i") * 7 + 3) % 8),
            region=((pl.col("i") * 13 + 5) % 4),
            price=(10.0 + ((pl.col("i") * 17 + 11) % 200).cast(pl.Float64) * 1.25),
            qty=(1 + (pl.col("i") % 10)),
            discount=(((pl.col("i") * 3) % 20).cast(pl.Float64) * 0.01),
        )
        .with_columns(revenue=(pl.col("price") * pl.col("qty") * (1.0 - pl.col("discount"))))
        .filter((pl.col("revenue") > 250.0) & (pl.col("qty") >= 3))
    )
    filtered = df.collect()
    agg = (
        filtered.lazy()
        .group_by(["dept", "region"])
        .agg(
            count=pl.len(),
            sum=pl.col("revenue").sum(),
            mean=pl.col("revenue").mean(),
            max=pl.col("revenue").max(),
        )
        .sort("sum", descending=True)
        .collect()
    )
    top_sum = float(agg["sum"][0])
    total_sum = float(agg["sum"].sum())
    ms = (time.perf_counter() - t0) * 1000.0
    print(f"COMPUTE_MS={ms:.3f} GROUPS={agg.height} ROWS={filtered.height} TOP_SUM={top_sum:.2f} TOTAL_SUM={total_sum:.2f}")


def run_numeric() -> None:
    t0 = time.perf_counter()
    n = 2_000_000
    res = (
        pl.DataFrame({"i": pl.int_range(0, n, eager=True)})
        .lazy()
        .select(
            z=(
                2.5 * ((pl.col("i") % 1000).cast(pl.Float64) * 0.05)
                - 1.25 * (((pl.col("i") * 7) % 1000).cast(pl.Float64) * 0.03)
                + 0.5
            )
        )
        .filter(pl.col("z") > 20.0)
        .select(
            count=pl.len(),
            sq_sum=(pl.col("z") * pl.col("z")).sum(),
            mean=pl.col("z").mean(),
        )
        .collect()
    )
    count = int(res["count"][0])
    norm = math.sqrt(float(res["sq_sum"][0]))
    mean = float(res["mean"][0])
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

    df = pl.DataFrame({"bucket": buckets, "steps": steps_arr, "score": scores})
    agg = df.group_by("bucket").agg(
        total=pl.col("score").sum(),
        max_steps=pl.col("steps").max(),
    )
    max_steps = int(agg["max_steps"].max())
    total_score = float(agg["total"].sum())
    ms = (time.perf_counter() - t0) * 1000.0
    print(f"COMPUTE_MS={ms:.3f} BUCKETS={agg.height} MAX_STEPS={max_steps} TOTAL_SCORE={total_score:.2f}")


def run_bulk_xfer() -> None:
    t0 = time.perf_counter()
    n = 1_000_000
    vals = (pl.int_range(0, n, eager=True) % 1000).cast(pl.Float64) * 0.25
    out = vals * 2.0 + 1.0
    total = float(out.sum())
    ms = (time.perf_counter() - t0) * 1000.0
    print(f"COMPUTE_MS={ms:.3f} LEN={out.len()} SUM={total:.2f}")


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

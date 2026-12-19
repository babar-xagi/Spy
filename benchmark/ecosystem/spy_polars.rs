use std::time::Instant;

use python::polars as pl;
use spy_runtime::prelude::*;

#[inline(always)]
fn score_row(i: usize) -> (i64, i64, f64) {
    let mut x = (i % 50_000) as u64 + 1;
    let mut steps = 0i64;
    while x > 1 && steps < 500 {
        if (x & 1) == 0 {
            x >>= 1;
        } else {
            x = 3 * x + 1;
        }
        steps += 1;
    }
    let score = (steps as f64) * (1.0 + (i % 7) as f64 * 0.1);
    ((i & 15) as i64, steps, score)
}

fn run_noop() {
    println!("ok");
}

fn run_startup() {
    let _pl_ver: String = pl.__version__;
    println!("ok");
}

fn run_etl() {
    let t0 = Instant::now();
    let n: i64 = 500_000;

    let filtered = pl
        .DataFrame({"i": pl.int_range(0, n, eager=True)})
        .lazy()
        .select(
            dept=(pl.col("i") * 7 + 3) % 8,
            region=(pl.col("i") * 13 + 5) % 4,
            price=((pl.col("i") * 17 + 11) % 200).cast(pl.Float64) * 1.25 + 10.0,
            qty=(pl.col("i") % 10) + 1,
            discount=((pl.col("i") * 3) % 20).cast(pl.Float64) * 0.01
        )
        .with_columns(revenue=pl.col("price") * pl.col("qty") * (1.0 - pl.col("discount")))
        .filter((pl.col("revenue") > 250.0) & (pl.col("qty") >= 3))
        .collect();

    let agg = filtered
        .lazy()
        .group_by(["dept", "region"])
        .agg(
            count=pl.len(),
            sum=pl.col("revenue").sum(),
            mean=pl.col("revenue").mean(),
            max=pl.col("revenue").max()
        )
        .sort("sum", descending=True)
        .collect();

    let groups: usize = agg.height;
    let rows: usize = filtered.height;
    let top_sum: f64 = agg["sum"][0];
    let total_sum: f64 = agg["sum"].sum();

    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "COMPUTE_MS={ms:.3} GROUPS={groups} ROWS={rows} TOP_SUM={top_sum:.2} TOTAL_SUM={total_sum:.2}"
    );
}

fn run_numeric() {
    let t0 = Instant::now();
    let n: i64 = 2_000_000;

    let res = pl
        .DataFrame({"i": pl.int_range(0, n, eager=True)})
        .lazy()
        .select(
            z=((pl.col("i") % 1000).cast(pl.Float64) * 0.05) * 2.5
                - (((pl.col("i") * 7) % 1000).cast(pl.Float64) * 0.03) * 1.25
                + 0.5
        )
        .filter(pl.col("z") > 20.0)
        .select(
            count=pl.len(),
            sq_sum=(pl.col("z") * pl.col("z")).sum(),
            mean=pl.col("z").mean()
        )
        .collect();

    let count: usize = res["count"][0];
    let sq_sum: f64 = res["sq_sum"][0];
    let norm = sq_sum.sqrt();
    let mean: f64 = res["mean"][0];

    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("COMPUTE_MS={ms:.3} COUNT={count} NORM={norm:.2} MEAN={mean:.4}");
}

fn aggregate_hybrid(t0: Instant, buckets: Vec<i64>, steps: Vec<i64>, scores: Vec<f64>) {
    // Same simple Python-like API — zero-copy Arrow C Data Interface (`__arrow_c_array__`), no NumPy!
    let df = pl.DataFrame({
        "bucket": buf(buckets),
        "steps": buf(steps),
        "score": buf(scores)
    });
    let agg = df
        .group_by("bucket")
        .agg(total=pl.col("score").sum(), max_steps=pl.col("steps").max());

    let n_buckets: usize = agg.height;
    let max_steps: i64 = agg["max_steps"].max();
    let total_score: f64 = agg["total"].sum();

    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "COMPUTE_MS={ms:.3} BUCKETS={n_buckets} MAX_STEPS={max_steps} TOTAL_SCORE={total_score:.2}"
    );
}

fn run_hybrid() {
    let t0 = Instant::now();
    let n: usize = 250_000;
    let mut buckets = Vec::with_capacity(n);
    let mut steps = Vec::with_capacity(n);
    let mut scores = Vec::with_capacity(n);
    for i in 0..n {
        let (b, s, sc) = score_row(i);
        buckets.push(b);
        steps.push(s);
        scores.push(sc);
    }
    aggregate_hybrid(t0, buckets, steps, scores);
}

fn run_hybrid_par() {
    let t0 = Instant::now();
    let (buckets, steps, scores) = par_map3(250_000, score_row);
    aggregate_hybrid(t0, buckets, steps, scores);
}

fn run_bulk_xfer() {
    let _pl_ready: String = pl.__version__;
    let t0 = Instant::now();
    let n: usize = 1_000_000;
    let vals: Vec<f64> = (0..n).map(|i| (i % 1000) as f64 * 0.25).collect();
    // Zero-copy Rust -> Polars via Arrow C Data Interface, fast PyBuffer memcpy back via `.to_numpy()`
    let s = pl.Series("v", buf(vals)) * 2.0 + 1.0;
    let out: Vec<f64> = s;
    let total: f64 = out.iter().sum();
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("COMPUTE_MS={ms:.3} LEN={} SUM={total:.2}", out.len());
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "startup".to_owned());
    match mode.as_str() {
        "noop" => run_noop(),
        "startup" => run_startup(),
        "etl" => run_etl(),
        "numeric" => run_numeric(),
        "hybrid" => run_hybrid(),
        "hybrid_par" => run_hybrid_par(),
        "bulk_xfer" => run_bulk_xfer(),
        other => panic!("unknown mode: {other}"),
    }
}

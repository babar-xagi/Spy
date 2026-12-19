use std::time::Instant;

use python::numpy as np;
use python::pandas as pd;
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
    let _np_ver: String = np.__version__;
    let _pd_ver: String = pd.__version__;
    println!("ok");
}

fn run_etl() {
    let t0 = Instant::now();
    let n: i64 = 500_000;

    let idx = np.arange(n, dtype=np.int64);
    let dept = (idx * 7 + 3) % 8;
    let region = (idx * 13 + 5) % 4;
    let price = ((idx * 17 + 11) % 200).astype(np.float64) * 1.25 + 10.0;
    let qty = (idx % 10) + 1;
    let discount = ((idx * 3) % 20).astype(np.float64) * 0.01;

    let df = pd.DataFrame({
        "dept": dept,
        "region": region,
        "price": price,
        "qty": qty,
        "discount": discount
    }, copy=false);
    df["revenue"] = df["price"] * df["qty"] * (1.0 - df["discount"]);
    let filtered = df[(df["revenue"] > 250.0) & (df["qty"] >= 3)];
    let agg = filtered
        .groupby(["dept", "region"])["revenue"]
        .agg(["count", "sum", "mean", "max"])
        .sort_values("sum", ascending=False);

    let groups: usize = agg.shape[0];
    let rows: usize = filtered.shape[0];
    let top_sum: f64 = agg["sum"].iloc[0];
    let total_sum: f64 = agg["sum"].sum();

    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "COMPUTE_MS={ms:.3} GROUPS={groups} ROWS={rows} TOP_SUM={top_sum:.2} TOTAL_SUM={total_sum:.2}"
    );
}

fn run_numeric() {
    let _np_ready: String = np.__version__;
    let t0 = Instant::now();
    let n: i64 = 2_000_000;

    let idx = np.arange(n, dtype=np.int64);
    let x = (idx % 1000).astype(np.float64) * 0.05;
    let y = ((idx * 7) % 1000).astype(np.float64) * 0.03;
    let z = x * 2.5 - y * 1.25 + 0.5;
    let m = z[z > 20.0];

    let count: usize = m.size;
    let dot: f64 = np.dot(m, m);
    let norm = dot.sqrt();
    let mean: f64 = m.mean();

    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("COMPUTE_MS={ms:.3} COUNT={count} NORM={norm:.2} MEAN={mean:.4}");
}

fn aggregate_hybrid(t0: Instant, buckets: Vec<i64>, steps: Vec<i64>, scores: Vec<f64>) {
    // Simple Python-like API + true zero-copy PEP 3118 / NumPy transfer via `buf(...)`
    let df = pd.DataFrame({
        "bucket": buf(buckets),
        "steps": buf(steps),
        "score": buf(scores)
    }, copy=false);
    let agg = df.groupby("bucket").agg({
        "score": "sum",
        "steps": "max"
    });
    let n_buckets: usize = agg.shape[0];
    let max_steps: i64 = agg["steps"].max();
    let total_score: f64 = agg["score"].sum();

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
    let _np_ready: String = np.__version__;
    let t0 = Instant::now();
    let n: usize = 1_000_000;
    let vals: Vec<f64> = (0..n).map(|i| (i % 1000) as f64 * 0.25).collect();
    // Zero-copy Rust -> NumPy, compute in NumPy, fast PyBuffer memcpy back to Rust Vec<f64>
    let out: Vec<f64> = np.asarray(buf(vals)) * 2.0 + 1.0;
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

// Phase 9 — Clean, Python-like High-Performance Hybrid Example
//
// Combines multi-core native Rust (`par_map3`) with zero-copy handoff (`buf(...)`)
// directly into real Pandas and NumPy using idiomatic Python syntax.
//
// Run (cached after first compile; `--lazy` skips CPython init until first Python use):
//   spy run --release --lazy examples/fast_hybrid.rs

use python::numpy as np;
use python::pandas as pd;
use spy_runtime::prelude::*;

fn score_row(i: usize) -> (i64, i64, f64) {
    let mut x = (i % 50_000) as u64 + 1;
    let mut steps = 0i64;
    while x > 1 && steps < 500 {
        x = if (x & 1) == 0 { x >> 1 } else { 3 * x + 1 };
        steps += 1;
    }
    let score = (steps as f64) * (1.0 + (i % 7) as f64 * 0.1);
    ((i & 15) as i64, steps, score)
}

fn main() {
    // 1. Run non-vectorizable scoring across all CPU cores (zero extra dependencies)
    let (buckets, steps, scores) = par_map3(250_000, score_row);

    // 2. Hand Rust Vecs to Pandas with zero copies using Python-simple `buf(...)`
    let df = pd.DataFrame({
        "bucket": buf(buckets),
        "steps": buf(steps),
        "score": buf(scores)
    }, copy=False);

    let summary = df.groupby("bucket").agg({
        "score": "sum",
        "steps": "max"
    });

    // 3. Extract NumPy/Pandas arrays straight back into Rust Vec<f64> via fast PyBuffer memcpy
    let bucket_totals: Vec<f64> = np.asarray(summary["score"]);
    let grand_total: f64 = bucket_totals.iter().sum();

    println!("Scored 250,000 rows on {} thread(s)", num_threads());
    println!("Grand total score: {grand_total:.2}");
    println!("{summary}");
}

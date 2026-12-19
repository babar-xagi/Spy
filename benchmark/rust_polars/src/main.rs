use std::time::Instant;

use polars::prelude::*;

fn run_startup() {
    let s = Series::new("a".into(), &[1i64]);
    let _ = s.len();
    println!("ok");
}

fn run_etl() {
    let t0 = Instant::now();
    let n: i64 = 500_000;
    let idx: Vec<i64> = (0..n).collect();
    let df = DataFrame::new(vec![Column::new("i".into(), idx)]).unwrap();

    let filtered = df
        .lazy()
        .select([
            ((col("i") * lit(7i64) + lit(3i64)) % lit(8i64)).alias("dept"),
            ((col("i") * lit(13i64) + lit(5i64)) % lit(4i64)).alias("region"),
            (lit(10.0f64)
                + ((col("i") * lit(17i64) + lit(11i64)) % lit(200i64)).cast(DataType::Float64)
                    * lit(1.25f64))
            .alias("price"),
            (lit(1i64) + (col("i") % lit(10i64))).alias("qty"),
            (((col("i") * lit(3i64)) % lit(20i64)).cast(DataType::Float64) * lit(0.01f64))
                .alias("discount"),
        ])
        .with_column(
            (col("price") * col("qty").cast(DataType::Float64) * (lit(1.0f64) - col("discount")))
                .alias("revenue"),
        )
        .filter(col("revenue").gt(lit(250.0f64)).and(col("qty").gt_eq(lit(3i64))))
        .collect()
        .unwrap();

    let rows = filtered.height();
    let agg = filtered
        .lazy()
        .group_by([col("dept"), col("region")])
        .agg([
            len().alias("count"),
            col("revenue").sum().alias("sum"),
            col("revenue").mean().alias("mean"),
            col("revenue").max().alias("max"),
        ])
        .sort(
            ["sum"],
            SortMultipleOptions::default().with_order_descending(true),
        )
        .collect()
        .unwrap();

    let groups = agg.height();
    let sum_col = agg.column("sum").unwrap().f64().unwrap();
    let top_sum = sum_col.get(0).unwrap();
    let total_sum: f64 = sum_col.sum().unwrap();

    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "COMPUTE_MS={ms:.3} GROUPS={groups} ROWS={rows} TOP_SUM={top_sum:.2} TOTAL_SUM={total_sum:.2}"
    );
}

fn run_numeric() {
    let t0 = Instant::now();
    let n: i64 = 2_000_000;
    let idx: Vec<i64> = (0..n).collect();
    let df = DataFrame::new(vec![Column::new("i".into(), idx)]).unwrap();

    let res = df
        .lazy()
        .select([(lit(2.5f64) * ((col("i") % lit(1000i64)).cast(DataType::Float64) * lit(0.05f64))
            - lit(1.25f64)
                * (((col("i") * lit(7i64)) % lit(1000i64)).cast(DataType::Float64) * lit(0.03f64))
            + lit(0.5f64))
        .alias("z")])
        .filter(col("z").gt(lit(20.0f64)))
        .select([
            len().alias("count"),
            (col("z") * col("z")).sum().alias("sq_sum"),
            col("z").mean().alias("mean"),
        ])
        .collect()
        .unwrap();

    let count = res.column("count").unwrap().u32().unwrap().get(0).unwrap();
    let sq_sum = res.column("sq_sum").unwrap().f64().unwrap().get(0).unwrap();
    let norm = sq_sum.sqrt();
    let mean = res.column("mean").unwrap().f64().unwrap().get(0).unwrap();

    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("COMPUTE_MS={ms:.3} COUNT={count} NORM={norm:.2} MEAN={mean:.4}");
}

fn run_hybrid() {
    let t0 = Instant::now();
    let n: usize = 250_000;
    let mut buckets = Vec::with_capacity(n);
    let mut steps_vec = Vec::with_capacity(n);
    let mut scores = Vec::with_capacity(n);

    for i in 0..n {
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
        buckets.push((i & 15) as i64);
        steps_vec.push(steps);
        scores.push((steps as f64) * (1.0 + (i % 7) as f64 * 0.1));
    }

    let df = DataFrame::new(vec![
        Column::new("bucket".into(), buckets),
        Column::new("steps".into(), steps_vec),
        Column::new("score".into(), scores),
    ])
    .unwrap();

    let agg = df
        .lazy()
        .group_by([col("bucket")])
        .agg([
            col("score").sum().alias("total"),
            col("steps").max().alias("max_steps"),
        ])
        .collect()
        .unwrap();

    let n_buckets = agg.height();
    let max_steps = agg.column("max_steps").unwrap().i64().unwrap().max().unwrap();
    let total_score: f64 = agg.column("total").unwrap().f64().unwrap().sum().unwrap();

    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "COMPUTE_MS={ms:.3} BUCKETS={n_buckets} MAX_STEPS={max_steps} TOTAL_SCORE={total_score:.2}"
    );
}

fn run_bulk_xfer() {
    let t0 = Instant::now();
    let n: usize = 1_000_000;
    let vals: Vec<f64> = (0..n).map(|i| (i % 1000) as f64 * 0.25).collect();
    let s = Series::new("v".into(), vals);
    let out = (&s * 2.0f64) + 1.0f64;
    let total: f64 = out.f64().unwrap().sum().unwrap();
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("COMPUTE_MS={ms:.3} LEN={} SUM={total:.2}", out.len());
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "startup".to_owned());
    match mode.as_str() {
        "noop" | "startup" => run_startup(),
        "etl" => run_etl(),
        "numeric" => run_numeric(),
        "hybrid" => run_hybrid(),
        "bulk_xfer" => run_bulk_xfer(),
        other => panic!("unknown mode: {other}"),
    }
}

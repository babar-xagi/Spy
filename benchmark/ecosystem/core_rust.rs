use std::time::Instant;

fn run_startup() {
    println!("ok");
}

fn run_etl() {
    let t0 = Instant::now();
    let n: usize = 500_000;

    let mut counts = [0u64; 32];
    let mut sums = [0.0f64; 32];
    let mut maxs = [0.0f64; 32];
    let mut filtered_rows: usize = 0;

    for i in 0..n {
        let qty = 1 + (i % 10);
        if qty < 3 {
            continue;
        }
        let price = 10.0 + ((i * 17 + 11) % 200) as f64 * 1.25;
        let discount = ((i * 3) % 20) as f64 * 0.01;
        let rev = price * (qty as f64) * (1.0 - discount);
        if rev > 250.0 {
            let dept = (i * 7 + 3) % 8;
            let region = (i * 13 + 5) % 4;
            let idx = (dept << 2) | region;
            counts[idx] += 1;
            sums[idx] += rev;
            if rev > maxs[idx] {
                maxs[idx] = rev;
            }
            filtered_rows += 1;
        }
    }

    let mut groups: Vec<(f64, u64, f64, f64)> = (0..32)
        .filter(|&g| counts[g] > 0)
        .map(|g| (sums[g], counts[g], sums[g] / counts[g] as f64, maxs[g]))
        .collect();
    groups.sort_by(|a, b| b.0.total_cmp(&a.0));

    let top_sum = groups[0].0;
    let total_sum: f64 = groups.iter().map(|g| g.0).sum();
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "COMPUTE_MS={ms:.3} GROUPS={} ROWS={filtered_rows} TOP_SUM={top_sum:.2} TOTAL_SUM={total_sum:.2}",
        groups.len()
    );
}

fn run_numeric() {
    let t0 = Instant::now();
    let n: usize = 2_000_000;
    let mut count: usize = 0;
    let mut sq_sum = 0.0f64;
    let mut val_sum = 0.0f64;

    for i in 0..n {
        let x = (i % 1000) as f64 * 0.05;
        let y = ((i * 7) % 1000) as f64 * 0.03;
        let z = 2.5 * x - 1.25 * y + 0.5;
        if z > 20.0 {
            count += 1;
            val_sum += z;
            sq_sum += z * z;
        }
    }

    let norm = sq_sum.sqrt();
    let mean = val_sum / count as f64;
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("COMPUTE_MS={ms:.3} COUNT={count} NORM={norm:.2} MEAN={mean:.4}");
}

fn run_hybrid() {
    let t0 = Instant::now();
    let n: usize = 250_000;
    let mut bucket_sum = [0.0f64; 16];
    let mut bucket_max = [0u32; 16];

    for i in 0..n {
        let mut x = (i % 50_000) as u64 + 1;
        let mut steps = 0u32;
        while x > 1 && steps < 500 {
            if (x & 1) == 0 {
                x >>= 1;
            } else {
                x = 3 * x + 1;
            }
            steps += 1;
        }
        let score = (steps as f64) * (1.0 + (i % 7) as f64 * 0.1);
        let b = i & 15;
        bucket_sum[b] += score;
        if steps > bucket_max[b] {
            bucket_max[b] = steps;
        }
    }

    let max_steps = *bucket_max.iter().max().unwrap();
    let total_score: f64 = bucket_sum.iter().sum();
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("COMPUTE_MS={ms:.3} BUCKETS=16 MAX_STEPS={max_steps} TOTAL_SCORE={total_score:.2}");
}

fn run_hybrid_par() {
    let t0 = Instant::now();
    let n: usize = 250_000;
    let threads = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    let chunk = n.div_ceil(threads);
    let (bucket_sum, bucket_max) = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(threads);
        let mut start = 0;
        while start < n {
            let end = (start + chunk).min(n);
            handles.push(s.spawn(move || {
                let mut ls = [0.0f64; 16];
                let mut lm = [0u32; 16];
                for i in start..end {
                    let mut x = (i % 50_000) as u64 + 1;
                    let mut steps = 0u32;
                    while x > 1 && steps < 500 {
                        if (x & 1) == 0 {
                            x >>= 1;
                        } else {
                            x = 3 * x + 1;
                        }
                        steps += 1;
                    }
                    let score = (steps as f64) * (1.0 + (i % 7) as f64 * 0.1);
                    let b = i & 15;
                    ls[b] += score;
                    if steps > lm[b] {
                        lm[b] = steps;
                    }
                }
                (ls, lm)
            }));
            start = end;
        }
        let mut ts = [0.0f64; 16];
        let mut tm = [0u32; 16];
        for h in handles {
            let (ls, lm) = h.join().unwrap();
            for b in 0..16 {
                ts[b] += ls[b];
                if lm[b] > tm[b] {
                    tm[b] = lm[b];
                }
            }
        }
        (ts, tm)
    });
    let max_steps = *bucket_max.iter().max().unwrap();
    let total_score: f64 = bucket_sum.iter().sum();
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("COMPUTE_MS={ms:.3} BUCKETS=16 MAX_STEPS={max_steps} TOTAL_SCORE={total_score:.2}");
}

fn run_ffi_loop() {
    let t0 = Instant::now();
    let mut total = 0.0f64;
    for i in 1..=100_000u64 {
        total += (i as f64).sqrt();
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("COMPUTE_MS={ms:.3} SUM={total:.4}");
}

fn run_bulk_xfer() {
    let t0 = Instant::now();
    let n: usize = 1_000_000;
    let vals: Vec<f64> = (0..n).map(|i| (i % 1000) as f64 * 0.25).collect();
    let out: Vec<f64> = vals.iter().map(|&v| v * 2.0 + 1.0).collect();
    let total: f64 = out.iter().sum();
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
        "hybrid_par" => run_hybrid_par(),
        "ffi_loop" => run_ffi_loop(),
        "bulk_xfer" => run_bulk_xfer(),
        other => panic!("unknown mode: {other}"),
    }
}

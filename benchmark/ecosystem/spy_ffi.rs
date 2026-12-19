use std::time::Instant;

use python::math;

fn run_startup() {
    println!("ok");
}

fn run_ffi_loop() {
    let t0 = Instant::now();
    let mut total = 0.0f64;
    // Plain Python-like syntax — auto-optimized via CachedPyAttr + PEP 590 vectorcall + hoisted GilGuard
    for i in 1..=100_000u64 {
        let r: f64 = math.sqrt(i as f64);
        total += r;
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("COMPUTE_MS={ms:.3} SUM={total:.4}");
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "startup".to_owned());
    match mode.as_str() {
        "startup" => run_startup(),
        "ffi_loop" => run_ffi_loop(),
        other => panic!("unknown mode: {other}"),
    }
}

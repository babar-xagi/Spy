// Phase 5 — Executable Mixed Rust + Python-Style Syntax Showcase (Zero External Python Deps).
// Run directly with: `spy run examples/mixed_app.rs`
// Inspect generated Rust: `spy emit examples/mixed_app.rs`
// Inspect source map:     `spy emit --source-map examples/mixed_app.rs`

use python::collections as col;
use python::json;
use python::math;
use python::statistics as stats;

// Native Rust computation — compiles directly to native LLVM machine code.
fn native_sum(n: u64) -> u64 {
    let mut total = 0;
    for i in 0..n {
        total += i;
    }
    total
}

// Helper Rust function accepting a `SpyObject` and using natural Python syntax on it.
fn first_two_scores(data: &spy_runtime::SpyObject) -> Vec<i64> {
    let head: Vec<i64> = data["scores"][0:2];
    head
}

fn main() {
    // 1. Python dictionary + nested list literals mixed with native Rust values
    let dataset = {
        "project": "SPY",
        "phase": 5,
        "scores": [10, 20, 30, 40, 50],
        "empty": None,
        "active": true
    };

    // 2. Python item mutation (`d["key"] = value`)
    dataset["bonus"] = [5, 15, 25];

    // 3. Python slicing (including negative step `[::-1]`) & automatic Python -> Rust extraction
    let middle: Vec<i64> = dataset["scores"][1:4];
    let reversed: Vec<i64> = dataset["scores"][::-1];
    let head = first_two_scores(&dataset);

    // 4. Direct Python stdlib calls & automatic typed extraction
    let avg: f64 = stats.mean(dataset["scores"]);
    let root: f64 = math.sqrt(144.0);
    let pi: f64 = math.pi;

    // 5. Python class instantiation & chained method calls
    let counts = col.Counter(["rust", "python", "rust", "spy", "rust"]);
    let top_two = counts.most_common(2);

    // 6. Native Rust compute embedded right inside a Python dict literal
    let summary = {
        "project": dataset["project"],
        "avg_score": avg,
        "sqrt_144": root,
        "head": head,
        "middle": middle,
        "native_sum": native_sum(10_000_000)
    };

    // 7. Heterogeneous Python keyword arguments (`bool` + `int`)
    let encoded: String = json.dumps(summary, sort_keys=true, indent=2);

    // 8. Explicit Python exception capture via `SpyResult<T>`
    let domain_err: spy_runtime::SpyResult<f64> = math.sqrt(-1.0);
    let caught = match domain_err {
        Ok(v) => format!("unexpected ok: {v}"),
        Err(err) => format!("caught cleanly -> {err}"),
    };

    println!("pi={pi:.4}, sqrt(144)={root}, avg={avg:.1}");
    println!("head={head:?}, middle={middle:?}, reversed={reversed:?}");
    println!("top_two={top_two}, bonus_last={}", dataset["bonus"][-1]);
    println!("error check: {caught}");
    println!("JSON summary:\n{encoded}");
}

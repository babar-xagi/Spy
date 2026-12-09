// Phase 4 — Custom SPY Parser showcase (mixed Rust + Python-style syntax).
// Inspect the generated mixed AST with: `spy ast examples/mixed_syntax.rs`

use python::pandas as pd;
use python::numpy as np;
use python::json;

// Native Rust function
fn calculate(n: u64) -> u64 {
    let mut total = 0;

    for i in 0..n {
        total += i;
    }

    total
}

fn main() {
    // Python dictionary literal + Python list literals passed to pd.DataFrame(...)
    let df = pd.DataFrame({
        "A": [1, 2, 3],
        "B": [4, 5, 6]
    });

    // Chained Python indexing, slicing, method call, and attribute access
    let maximum = df["B"].max();
    let shape = df.shape;
    let first_two = df["A"][0:2];

    // Python NumPy array & aggregation
    let array = np.array([10, 20, 30]);
    let avg = np.mean([10, 20, 30]);

    // Python keyword arguments mixed with Rust variable references
    let summary = {
        "max": maximum,
        "avg": avg,
        "native_sum": calculate(100_000_000)
    };
    let encoded = json.dumps(summary, sort_keys=true, indent=2);

    println!(
        "Maximum: {}, Shape: {}, Slice: {}, Array: {}, JSON: {}",
        maximum, shape, first_two, array, encoded
    );
}

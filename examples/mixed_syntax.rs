// Phase 4–5 — Mixed Rust + Python-style syntax showcase (Pandas + NumPy + JSON + Rust).
// Inspect the AST:            `spy ast examples/mixed_syntax.rs`
// Inspect generated Rust:     `spy emit examples/mixed_syntax.rs`
// Inspect source map:         `spy emit --source-map examples/mixed_syntax.rs`
// Type-check without running: `spy check examples/mixed_syntax.rs`
// Run (requires pandas/numpy):`spy run examples/mixed_syntax.rs`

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
    // (`.item()` converts NumPy `int64`/`float64` scalars to native JSON-serializable Python scalars)
    let summary = {
        "max": maximum.item(),
        "avg": avg.item(),
        "native_sum": calculate(100_000_000)
    };
    let encoded = json.dumps(summary, sort_keys=true, indent=2);

    println!(
        "Maximum: {}, Shape: {}, Slice: {}, Array: {}, JSON: {}",
        maximum, shape, first_two, array, encoded
    );
}

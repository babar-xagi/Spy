// Phase 7 — Real Pandas & NumPy Ecosystem Showcase (with boolean masks, arithmetic,
// multi-axis .loc/.iloc indexing, NumPy scalar/matrix extraction, CSV & groupby).
//
// Setup once:
//   uv venv .venv && uv pip install --python .venv/bin/python numpy pandas
// Run directly:
//   spy run examples/pandas_numpy.rs

use python::io;
use python::numpy as np;
use python::pandas as pd;

// Native Rust computation running at full LLVM speed alongside Pandas/NumPy
fn rust_weighted_sum(values: &[f64]) -> f64 {
    values
        .iter()
        .enumerate()
        .map(|(idx, v)| (idx as f64 + 1.0) * v)
        .sum()
}

fn main() {
    // 1. Build a real Pandas DataFrame from mixed Python literals + Rust `Vec<i64>`
    let bonus: Vec<i64> = vec![5, 10, 15, 20];
    let df = pd.DataFrame({
        "name": ["Alice", "Bob", "Carol", "Dave"],
        "dept": ["eng", "eng", "ml", "ml"],
        "score": [80, 65, 95, 72],
        "bonus": bonus
    });

    // 2. Column arithmetic (`+`, `*`) & new column assignment
    df["total"] = df["score"] + df["bonus"] * 2;
    let totals: Vec<i64> = df["total"];
    assert_eq!(totals, vec![90, 85, 125, 112]);

    // 3. Boolean mask filtering (`>`, `>=`, `<=`, `&`, `~`)
    let high = df[df["score"] > 75];
    let high_names: Vec<String> = high["name"];
    assert_eq!(high_names, vec!["Alice", "Carol"]);

    let band = df[(df["score"] >= 70) & (df["score"] <= 90)];
    let band_names: Vec<String> = band["name"];
    assert_eq!(band_names, vec!["Alice", "Dave"]);

    let not_alice = df[~(df["name"] == "Alice")];
    let not_alice_len: usize = not_alice.shape[0];
    assert_eq!(not_alice_len, 3);

    // 4. Multi-axis indexing (`.loc[start:stop, col]`, `.iloc[row, col]`) & mutation
    let first_three_names: Vec<String> = df.loc[0:2, "name"];
    assert_eq!(first_three_names, vec!["Alice", "Bob", "Carol"]);

    let bob_score: i64 = df.iloc[1, 2];
    assert_eq!(bob_score, 65);

    df.loc[1, "score"] = 70;
    let updated_bob_score: i64 = df.iloc[1, 2];
    assert_eq!(updated_bob_score, 70);

    // 5. GroupBy aggregation & CSV roundtrip via `io.StringIO`
    let dept_means = df.groupby("dept")["score"].mean();
    let eng_mean: f64 = dept_means["eng"];
    let ml_mean: f64 = dept_means["ml"];
    assert!((eng_mean - 75.0).abs() < 1e-12);
    assert!((ml_mean - 83.5).abs() < 1e-12);

    let csv_text = "x,y\n1,10\n2,20\n3,30\n";
    let csv_df = pd.read_csv(io.StringIO(csv_text));
    let csv_y_sum: i64 = csv_df["y"].sum();
    assert_eq!(csv_y_sum, 60);

    // 6. Real NumPy 1D/2D arrays, broadcasting, boolean indexing, multi-axis slices & scalars
    let arr = np.array([10.0, 20.0, 30.0, 40.0]);
    let scaled: Vec<f64> = arr * 2.0 + 5.0;
    assert_eq!(scaled, vec![25.0, 45.0, 65.0, 85.0]);

    let gt_15: Vec<f64> = arr[arr > 15.0];
    assert_eq!(gt_15, vec![20.0, 30.0, 40.0]);

    let has_any_gt_35: bool = np.any(arr > 35.0);
    assert!(has_any_gt_35);

    let mat = np.array([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]);
    let col1: Vec<f64> = mat[:, 1];
    assert_eq!(col1, vec![2.0, 5.0]);
    let mat_rust: Vec<Vec<f64>> = mat;
    assert_eq!(mat_rust, vec![vec![1.0, 2.0, 3.0], vec![4.0, 5.0, 6.0]]);

    // 7. Combine NumPy output with native Rust computation
    let rust_score = rust_weighted_sum(&scaled);
    assert!((rust_score - 650.0).abs() < 1e-12);

    println!("Pandas version : {}", pd.__version__);
    println!("NumPy version  : {}", np.__version__);
    println!("DataFrame:\n{df}");
    println!("high_names={high_names:?}, band_names={band_names:?}, csv_y_sum={csv_y_sum}");
    println!("dept means: eng={eng_mean:.1}, ml={ml_mean:.1}");
    println!("numpy col1={col1:?}, scaled={scaled:?}, rust_weighted_sum={rust_score:.1}");
}

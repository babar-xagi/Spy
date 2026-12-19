use std::fs;
use std::path::PathBuf;
use std::process::Command;

use spy_compiler::{build_file, check_file, run_file, BuildOptions};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn unique_temp_rs(stem: &str, content: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!("{stem}-{}-{nanos}.rs", std::process::id()));
    fs::write(&path, content).expect("temp SPY source file should write");
    path
}

#[test]
fn phase6_checks_builds_and_runs_rust_python_interop_example() {
    let root = workspace_root();
    let example = root.join("examples/rust_python_interop.rs");

    let artifact =
        check_file(&example, None).expect("examples/rust_python_interop.rs should pass SPY check");
    assert!(artifact.requires_python_runtime);
    assert_eq!(artifact.python_imports.len(), 5);
    assert!(artifact.lowered_expr_count >= 15);

    let out_bin = std::env::temp_dir().join(format!("spy-interop-{}", std::process::id()));
    let build_res = build_file(
        &example,
        &BuildOptions {
            release: false,
            output: Some(out_bin.clone()),
            edition: None,
            ..Default::default()
        },
    )
    .expect("examples/rust_python_interop.rs should build");
    assert!(build_res.output_binary.is_file());

    let output = Command::new(&out_bin)
        .output()
        .expect("built SPY Phase 6 binary should run directly");
    assert!(
        output.status.success(),
        "Phase 6 binary failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("coords=(42, 99), avg=25.0, rev=[30, 20, 10]"));
    assert!(stdout.contains("top=(rust, 3), upper_tags=[\"RUST\", \"PYTHON\", \"SPY\"]"));
    assert!(stdout.contains("sha256_bytes=32"));
    assert!(stdout.contains("struct roundtrip ok: User { name: \"Ada\""));
    assert!(stdout.contains("namespace -> struct ok: User { name: \"Grace\""));
    assert!(stdout.contains("failed to convert Python `str` into Rust `i64`"));
    let _ = fs::remove_file(&out_bin);

    let code = run_file(&example, &BuildOptions::default(), &[]).expect("run_file should succeed");
    assert_eq!(code, 0);
}

#[test]
fn phase6_checks_roadmap_pandas_vec_interop_example() {
    let src = r#"
use python::pandas as pd;

fn main() {
    let numbers = vec![10, 20, 30];

    let df = pd.DataFrame({
        "Numbers": numbers
    });

    println!("{}", df);
}
"#;
    let file = unique_temp_rs("spy_phase6_pandas_vec", src);
    let checked = check_file(&file, None)
        .expect("roadmap Phase 6 Pandas Vec<i32> example must pass `spy check`");
    assert_eq!(checked.python_imports.len(), 1);
    assert_eq!(checked.lowered_expr_count, 1);
    let _ = fs::remove_file(&file);
}

#[test]
fn phase6_runs_if_else_returns_nested_collections_and_for_loops_end_to_end() {
    let src = r#"
use std::collections::{BTreeSet, HashMap, HashSet};

use python::builtins;
use python::math;
use python::statistics as stats;
use spy_runtime::{SpyBytes, SpyObject, SpyResult};

fn pick_branch(data: &SpyObject, use_a: bool) -> Vec<i64> {
    if use_a {
        data["a"]
    } else {
        data["b"]
    }
}

fn checked_sqrt(x: f64) -> SpyResult<f64> {
    math.sqrt(x)
}

fn sum_via_python_for(data: &SpyObject) -> i64 {
    let items = data["a"];
    let mut total: i64 = 0;
    for item in &items {
        let v: i64 = item;
        total += v;
    }
    total
}

fn main() {
    let data = {
        "a": [1, 2, 3, 4],
        "b": [10, 20],
        "nested": {"k1": [1, 2], "k2": [3, 4]},
        "unique": [5, 2, 5, 1, 2]
    };

    assert_eq!(pick_branch(&data, true), vec![1, 2, 3, 4]);
    assert_eq!(pick_branch(&data, false), vec![10, 20]);
    assert_eq!(sum_via_python_for(&data), 10);

    assert!((checked_sqrt(81.0).unwrap() - 9.0).abs() < 1e-12);
    assert!(checked_sqrt(-4.0).is_err());

    let nested_map: HashMap<String, Vec<i64>> = data["nested"];
    assert_eq!(nested_map["k2"], vec![3, 4]);

    let py_set = builtins.set(data["unique"]);
    let hset: HashSet<i64> = py_set;
    let bset: BTreeSet<i64> = py_set;
    assert_eq!(hset.len(), 3);
    assert_eq!(bset.into_iter().collect::<Vec<_>>(), vec![1, 2, 5]);
    // Also verify Rust HashSet -> Python set roundtrip
    let set_len: usize = builtins.len(hset);
    assert_eq!(set_len, 3);

    let rust_arr = [2.0_f64, 4.0, 6.0, 8.0];
    let avg: f64 = stats.mean(rust_arr);
    assert!((avg - 5.0).abs() < 1e-12);

    let bin = SpyBytes::from(b"SPY6".as_slice());
    let wrapped = {"bin": bin};
    let back_bin: SpyBytes = wrapped["bin"];
    assert_eq!(back_bin.as_slice(), b"SPY6");

    println!("PHASE6_INTEROP_END_TO_END_OK");
}
"#;
    let file = unique_temp_rs("spy_phase6_e2e", src);
    let out_bin = file.with_extension("bin");

    build_file(
        &file,
        &BuildOptions {
            release: false,
            output: Some(out_bin.clone()),
            edition: None,
            ..Default::default()
        },
    )
    .expect("Phase 6 end-to-end program should compile cleanly");

    let output = Command::new(&out_bin).output().expect("binary should run");
    assert!(
        output.status.success(),
        "Phase 6 e2e failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("PHASE6_INTEROP_END_TO_END_OK"));

    let _ = fs::remove_file(&file);
    let _ = fs::remove_file(&out_bin);
}

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use spy_compiler::{build_file, inspect_python_build_environment, run_file, BuildOptions};

fn unique_temp_path(stem: &str, ext: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("{stem}-{}-{nanos}.{ext}", std::process::id()))
}

fn python_has_packages(python_exe: &Path, packages: &[&str]) -> bool {
    let script = packages
        .iter()
        .map(|p| format!("import {p}"))
        .collect::<Vec<_>>()
        .join("; ");
    Command::new(python_exe)
        .arg("-c")
        .arg(script)
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn phase9_lazy_imports_skip_cpython_init_and_unused_missing_modules() {
    let src = r#"
use python::spy_never_installed_lazy_999 as missing;
use python::math;

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "pure".to_owned());
    if mode == "pure" {
        assert!(!spy_runtime::SpyRuntime::is_initialized(), "CPython must remain uninitialized on --lazy pure path");
        println!("LAZY_PURE_OK");
    } else if mode == "math" {
        let r: f64 = math.sqrt(81.0);
        assert!((r - 9.0).abs() < 1e-12);
        println!("LAZY_MATH_OK");
    } else {
        let _: String = missing.anything();
    }
}
"#;
    let file = unique_temp_path("spy_phase9_lazy", "rs");
    let bin = unique_temp_path("spy_phase9_lazy", "bin");
    fs::write(&file, src).unwrap();

    build_file(
        &file,
        &BuildOptions {
            release: false,
            output: Some(bin.clone()),
            lazy_imports: true,
            ..Default::default()
        },
    )
    .expect("lazy SPY program should compile");

    let pure_out = Command::new(&bin).arg("pure").output().unwrap();
    assert!(
        pure_out.status.success(),
        "lazy pure path failed:\n{}",
        String::from_utf8_lossy(&pure_out.stderr)
    );
    assert!(String::from_utf8_lossy(&pure_out.stdout).contains("LAZY_PURE_OK"));

    let math_out = Command::new(&bin).arg("math").output().unwrap();
    assert!(
        math_out.status.success(),
        "lazy math path failed:\n{}",
        String::from_utf8_lossy(&math_out.stderr)
    );
    assert!(String::from_utf8_lossy(&math_out.stdout).contains("LAZY_MATH_OK"));

    let missing_out = Command::new(&bin).arg("missing").output().unwrap();
    assert!(!missing_out.status.success());
    assert!(String::from_utf8_lossy(&missing_out.stderr).contains("spy_never_installed_lazy_999"));

    let _ = fs::remove_file(&file);
    let _ = fs::remove_file(&bin);
}

#[test]
fn phase9_inline_cached_loop_parallel_helpers_and_stdlib_zero_copy_buf() {
    let src = r#"
use python::math;
use python::zlib;
use spy_runtime::prelude::*;

fn main() {
    // 1. Inline-cached loop with hoisted GilGuard
    let mut sum = 0.0f64;
    for i in 1..=2000 {
        let r: f64 = math.sqrt(i as f64);
        sum += r;
    }
    let expected: f64 = (1..=2000).map(|i| (i as f64).sqrt()).sum();
    assert!((sum - expected).abs() < 1e-6);

    // 2. Zero-dep multi-core parallel map & map3 & reduce
    let n = 20_000usize;
    let sq = par_map(n, |i| (i * i) as i64);
    assert_eq!(sq[123], 123 * 123);

    let (a, b, c) = par_map3(n, |i| (i as i64, (i * 2) as i32, (i as f64) * 0.5));
    assert_eq!(a[500], 500);
    assert_eq!(b[500], 1000);
    assert!((c[500] - 250.0).abs() < 1e-12);

    let total: u64 = par_reduce(
        n,
        || 0u64,
        |acc, i| *acc += i as u64,
        |x, y| x + y,
    );
    assert_eq!(total, (n as u64) * ((n as u64) - 1) / 2);

    // 3. Zero-copy `buf(vec)` into stdlib `zlib` and `memoryview` without NumPy/Polars
    let payload: Vec<u8> = b"SPY zero-copy PEP 3118 buffer protocol!".repeat(64);
    let compressed: Vec<u8> = zlib.compress(buf(payload.clone()));
    let restored: Vec<u8> = zlib.decompress(buf(compressed));
    assert_eq!(restored, payload);

    println!("PHASE9_CORE_OPT_OK");
}
"#;
    let file = unique_temp_path("spy_phase9_core", "rs");
    fs::write(&file, src).unwrap();

    // Run twice to verify both cold compile and cached binary execution
    let code1 = run_file(&file, &BuildOptions::default(), &[]).expect("first run should succeed");
    assert_eq!(code1, 0);
    let code2 = run_file(&file, &BuildOptions::default(), &[]).expect("cached run should succeed");
    assert_eq!(code2, 0);

    let _ = fs::remove_file(&file);
}

#[test]
fn phase9_zero_copy_buf_works_with_numpy_pandas_and_polars_when_installed() {
    let (reports, preferred) = inspect_python_build_environment();
    let Some(idx) = preferred else {
        return;
    };
    let py = &reports[idx].python.executable;

    if python_has_packages(py, &["numpy", "pandas"]) {
        let src = r#"
use python::numpy as np;
use python::pandas as pd;
use spy_runtime::prelude::*;

fn main() {
    let ids: Vec<i64> = (0..10_000).collect();
    let vals: Vec<f64> = (0..10_000).map(|i| i as f64 * 1.5).collect();

    let id_buf = buf(ids);
    let val_buf = buf(vals);

    let df = pd.DataFrame({
        "id": id_buf,
        "val": val_buf
    }, copy=false);
    let sum_val: f64 = df["val"].sum();
    assert!((sum_val - 74_992_500.0).abs() < 1e-3);

    // Fast PEP 3118 bulk extraction back into Rust `Vec<f64>` and `Vec<i64>`
    let back_f64: Vec<f64> = np.asarray(df["val"]) * 2.0;
    assert_eq!(back_f64.len(), 10_000);
    assert!((back_f64[9999] - 29_997.0).abs() < 1e-9);

    let back_series: Vec<i64> = df["id"];
    assert_eq!(back_series[9999], 9999);

    // Verify NumPy zero-copy memory sharing on two views of the same `SpyArray`
    let shared = buf(vec![1.0f64, 2.0, 3.0, 4.0]);
    let v1 = np.asarray(shared);
    let v2 = np.asarray(shared);
    let is_shared: bool = np.shares_memory(v1, v2);
    assert!(is_shared, "two np.asarray views of the same SpyArray must share memory");

    println!("PHASE9_PD_NP_OK");
}
"#;
        let file = unique_temp_path("spy_phase9_pd_np", "rs");
        fs::write(&file, src).unwrap();
        let code = run_file(&file, &BuildOptions::default(), &[])
            .expect("zero-copy pandas/numpy test should run");
        assert_eq!(code, 0);
        let _ = fs::remove_file(&file);
    }

    if python_has_packages(py, &["polars"]) {
        let src = r#"
use python::polars as pl;
use spy_runtime::prelude::*;

fn main() {
    // Notice: NumPy is NOT imported here — Polars consumes `__arrow_c_array__` directly!
    let ids: Vec<i64> = (0..10_000).collect();
    let vals: Vec<f64> = (0..10_000).map(|i| i as f64 * 2.5).collect();

    let df = pl.DataFrame({
        "id": buf(ids),
        "val": buf(vals)
    });
    let sum_val: f64 = df["val"].sum();
    assert!((sum_val - 124_987_500.0).abs() < 1e-3);

    println!("PHASE9_POLARS_ARROW_OK");
}
"#;
        let file = unique_temp_path("spy_phase9_polars", "rs");
        fs::write(&file, src).unwrap();
        let code = run_file(&file, &BuildOptions::default(), &[])
            .expect("zero-copy polars arrow test should run");
        assert_eq!(code, 0);
        let _ = fs::remove_file(&file);
    }
}

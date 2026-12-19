use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use spy_compiler::{
    build_file, check_file, inspect_python_build_environment, run_file, BuildOptions,
};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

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
fn phase7_checks_pandas_numpy_example_and_runs_live_when_installed() {
    let root = workspace_root();
    let pandas_example = root.join("examples/pandas_numpy.rs");
    let roadmap_example = root.join("examples/mixed_syntax.rs");

    // Always verify static SPY compilation/type-checking regardless of installed Python packages
    let checked = check_file(&pandas_example, None)
        .expect("examples/pandas_numpy.rs must always pass `spy check`");
    assert_eq!(checked.python_imports.len(), 3);
    assert!(checked.lowered_expr_count >= 25);

    let (reports, preferred) = inspect_python_build_environment();
    let Some(idx) = preferred else {
        eprintln!("skipping live pandas/numpy execution: no compatible Python found");
        return;
    };
    let best_py = &reports[idx].python;
    if !python_has_packages(&best_py.executable, &["numpy", "pandas"]) {
        eprintln!(
            "skipping live pandas/numpy execution: numpy/pandas not installed in {}",
            best_py.executable.display()
        );
        return;
    }

    // 1. Build & run `examples/pandas_numpy.rs` as a standalone binary with VIRTUAL_ENV unset
    let pandas_bin = unique_temp_path("spy_phase7_pandas_numpy", "bin");
    build_file(
        &pandas_example,
        &BuildOptions {
            release: false,
            output: Some(pandas_bin.clone()),
            edition: None,
            ..Default::default()
        },
    )
    .expect("examples/pandas_numpy.rs should build");

    let out = Command::new(&pandas_bin)
        .env_remove("VIRTUAL_ENV")
        .env_remove("PYO3_PYTHON")
        .env_remove("SPY_SITE_PACKAGES")
        .output()
        .expect("standalone pandas_numpy binary should execute");
    assert!(
        out.status.success(),
        "standalone pandas_numpy binary failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Pandas version :"));
    assert!(stdout.contains("NumPy version  :"));
    assert!(stdout.contains("high_names=[\"Alice\", \"Carol\"]"));
    assert!(stdout.contains("dept means: eng=75.0, ml=83.5"));
    assert!(stdout.contains("numpy col1=[2.0, 5.0]"));
    assert!(stdout.contains("rust_weighted_sum=650.0"));
    let _ = fs::remove_file(&pandas_bin);

    // 2. Build & run the original roadmap `examples/mixed_syntax.rs` LIVE against real Pandas & NumPy!
    let mixed_bin = unique_temp_path("spy_phase7_mixed_syntax", "bin");
    build_file(
        &roadmap_example,
        &BuildOptions {
            release: false,
            output: Some(mixed_bin.clone()),
            edition: None,
            ..Default::default()
        },
    )
    .expect("examples/mixed_syntax.rs should build");

    let mixed_out = Command::new(&mixed_bin)
        .env_remove("VIRTUAL_ENV")
        .env_remove("PYO3_PYTHON")
        .env_remove("SPY_SITE_PACKAGES")
        .output()
        .expect("standalone mixed_syntax binary should execute");
    assert!(
        mixed_out.status.success(),
        "standalone mixed_syntax binary failed:\n{}",
        String::from_utf8_lossy(&mixed_out.stderr)
    );
    let mixed_stdout = String::from_utf8_lossy(&mixed_out.stdout);
    assert!(mixed_stdout.contains("Maximum: 6"));
    assert!(mixed_stdout.contains("Shape: (3, 2)"));
    assert!(mixed_stdout.contains("Array: [10 20 30]"));
    assert!(mixed_stdout.contains("\"native_sum\": 4999999950000000"));
    let _ = fs::remove_file(&mixed_bin);
}

#[test]
fn phase7_runs_native_c_extension_stdlib_modules_and_binary_ops_end_to_end() {
    // Tests native CPython C-extensions (`_sqlite3`, `zlib`, `decimal`) plus Phase 7
    // binary arithmetic/comparison operators and `SpyBytes` binary roundtrips.
    let src = r#"
use python::decimal;
use python::sqlite3;
use python::zlib;
use spy_runtime::SpyBytes;

fn main() {
    // 1. Native C-extension `sqlite3` in-memory SQL database
    let conn = sqlite3.connect(":memory:");
    let cur = conn.cursor();
    cur.execute("CREATE TABLE items (name TEXT, price INTEGER)");
    cur.execute("INSERT INTO items VALUES ('rust', 10), ('python', 25), ('spy', 40)");
    let rows: Vec<(String, i64)> = cur.execute("SELECT name, price FROM items ORDER BY price DESC").fetchall();
    assert_eq!(rows, vec![("spy".to_owned(), 40), ("python".to_owned(), 25), ("rust".to_owned(), 10)]);
    conn.close();

    // 2. Native C-extension `zlib` compression + decompression with zero-box `SpyBytes`
    let original = SpyBytes::from(b"SPY super python native zlib test payload!".as_slice());
    let compressed: SpyBytes = zlib.compress(original, level=9);
    let restored: SpyBytes = zlib.decompress(compressed);
    assert_eq!(restored.as_slice(), b"SPY super python native zlib test payload!");

    // 3. Native C-extension `_decimal` with Phase 7 binary arithmetic & comparisons
    let a = decimal.Decimal("10.25");
    let b = decimal.Decimal("4.75");
    let sum_str: String = (a + b * 2).__str__();
    let is_gt: bool = a > b;
    assert_eq!(sum_str, "19.75");
    assert!(is_gt);

    println!("PHASE7_NATIVE_C_EXT_OK");
}
"#;
    let file = unique_temp_path("spy_phase7_cext", "rs");
    fs::write(&file, src).unwrap();

    let code = run_file(&file, &BuildOptions::default(), &[])
        .expect("native C-extension Phase 7 program should run cleanly");
    assert_eq!(code, 0);
    let _ = fs::remove_file(&file);
}

#[test]
fn phase7_discovers_project_venv_metadata_when_present() {
    let root = workspace_root();
    let local_venv_cfg = root.join(".venv/pyvenv.cfg");
    let (reports, preferred) = inspect_python_build_environment();
    assert!(preferred.is_some(), "host should have a compatible Python");
    if local_venv_cfg.is_file() {
        let best = &reports[preferred.unwrap()].python;
        // If PYO3_PYTHON / VIRTUAL_ENV wasn't explicitly pinned elsewhere, local .venv is preferred
        if std::env::var_os("PYO3_PYTHON").is_none() && std::env::var_os("VIRTUAL_ENV").is_none() {
            assert!(
                best.is_venv,
                "expected local .venv to be selected, got {:?}",
                best.executable
            );
            assert!(
                !best.site_packages.is_empty(),
                "local .venv must report site-packages directories"
            );
        }
    }
}

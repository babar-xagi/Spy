use std::fs;
use std::path::PathBuf;
use std::process::Command;

use spy_compiler::{
    build_file, check_file, parse_and_translate, run_file, BuildOptions, CompilerError,
};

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
fn phase5_checks_builds_and_runs_mixed_app_example() {
    let root = workspace_root();
    let example = root.join("examples/mixed_app.rs");

    let artifact = check_file(&example, None).expect("examples/mixed_app.rs should pass SPY check");
    assert!(artifact.requires_python_runtime);
    assert_eq!(artifact.python_imports.len(), 4);
    assert!(artifact.lowered_expr_count >= 12);
    assert!(!artifact.source_map.mappings.is_empty());

    let out_bin = std::env::temp_dir().join(format!("spy-mixed-app-{}", std::process::id()));
    let build_res = build_file(
        &example,
        &BuildOptions {
            release: false,
            output: Some(out_bin.clone()),
            edition: None,
            ..Default::default()
        },
    )
    .expect("examples/mixed_app.rs should build");
    assert!(build_res.output_binary.is_file());

    let direct_out = Command::new(&out_bin)
        .output()
        .expect("built SPY Phase 5 binary should run directly via embedded rpath");
    assert!(
        direct_out.status.success(),
        "direct run failed: {}",
        String::from_utf8_lossy(&direct_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&direct_out.stdout);
    assert!(stdout.contains("sqrt(144)=12, avg=30.0"));
    assert!(stdout.contains("head=[10, 20], middle=[20, 30, 40], reversed=[50, 40, 30, 20, 10]"));
    assert!(stdout.contains("bonus_last=25"));
    assert!(stdout.contains("ValueError"));
    assert!(stdout.contains("\"native_sum\": 49999995000000"));
    let _ = fs::remove_file(&out_bin);

    let code = run_file(&example, &BuildOptions::default(), &[]).expect("run_file should succeed");
    assert_eq!(code, 0);
}

#[test]
fn phase5_checks_roadmap_mixed_syntax_example_with_1_to_1_lines() {
    let root = workspace_root();
    let example = root.join("examples/mixed_syntax.rs");

    let (parsed, generated) =
        parse_and_translate(&example).expect("examples/mixed_syntax.rs should translate");
    assert_eq!(
        parsed.source.lines().count(),
        generated.rust_source.lines().count(),
        "generated Rust must preserve 1:1 line numbers"
    );
    assert_eq!(generated.lowered_expr_count, 8);
    assert_eq!(generated.source_map.mappings.len(), 12);

    let checked = check_file(&example, None)
        .expect("roadmap mixed_syntax.rs (Pandas + NumPy + JSON + Rust) must pass `spy check`");
    assert_eq!(checked.python_imports.len(), 3);
}

#[test]
fn phase5_runs_advanced_mixed_features_end_to_end() {
    let src = r#"
use std::collections::HashMap;
use python::types;
use python::math;

fn run_checks() -> spy_runtime::SpyResult<()> {
    // Attribute mutation on Python SimpleNamespace
    let ns = types.SimpleNamespace(count=1, label="init");
    ns.count = 42;
    let count_val: i64 = ns.count?;
    assert_eq!(count_val, 42);

    // Chained dict mutation, negative indexing, double-colon slices, unary ops
    let bag = {"nums": [10, 20, 30, 40, 50], "flag": False};
    let odd_idx: Vec<i64> = bag["nums"][1::2]?;
    assert_eq!(odd_idx, vec![20, 40]);

    let toggled = {"not_flag": not bag["flag"], "neg": -bag["nums"][0]};
    let not_flag: bool = toggled["not_flag"]?;
    let neg: i64 = toggled["neg"]?;
    assert!(not_flag);
    assert_eq!(neg, -10);

    // Typed HashMap & Option extraction
    let mapping: HashMap<String, i64> = {"x": 3, "y": 4}?;
    assert_eq!(mapping["x"] + mapping["y"], 7);
    let missing: Option<i64> = bag.get("absent")?;
    assert_eq!(missing, None);

    // Chained Python expr + Rust `SpyObject` method + Rust arithmetic
    let sum = math.sqrt(9.0).as_f64()? + math.sqrt(16.0).as_f64()?;
    assert!((sum - 7.0).abs() < 1e-12);

    // Embedded Python expression inside `format!` and `if` header
    let msg = format!("last={}", bag["nums"][-1]);
    assert_eq!(msg, "last=50");
    if bag["nums"][-1].as_i64()? == 50 {
        println!("PHASE5_ADVANCED_OK");
    }

    Ok(())
}

fn main() {
    run_checks().expect("advanced Phase 5 checks should pass");
}
"#;
    let file = unique_temp_rs("spy_phase5_advanced", src);
    let out_bin = file.with_extension("bin");

    let build_res = build_file(
        &file,
        &BuildOptions {
            release: false,
            output: Some(out_bin.clone()),
            edition: None,
            ..Default::default()
        },
    )
    .expect("advanced Phase 5 program should compile cleanly");
    assert!(build_res.output_binary.is_file());

    let output = Command::new(&out_bin).output().expect("binary should run");
    assert!(
        output.status.success(),
        "advanced Phase 5 run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("PHASE5_ADVANCED_OK"));

    let _ = fs::remove_file(&file);
    let _ = fs::remove_file(&out_bin);
}

#[test]
fn phase5_supports_standalone_python_dict_without_python_imports() {
    let src = r#"
fn main() {
    let cfg = {"host": "localhost", "port": 8080};
    let port: i64 = cfg["port"];
    assert_eq!(port, 8080);
    println!("STANDALONE_DICT_OK");
}
"#;
    let file = unique_temp_rs("spy_phase5_standalone_dict", src);
    let code = run_file(&file, &BuildOptions::default(), &[])
        .expect("standalone Python dict without imports should compile and run");
    assert_eq!(code, 0);
    let _ = fs::remove_file(&file);
}

#[test]
fn phase5_rewrites_compiler_diagnostics_using_source_map() {
    let src = r#"use python::math;

fn main() {
    let root: f64 = math.sqrt(144.0);
    let bad: u32 = "not_a_number";
    println!("{} {}", root, bad);
}
"#;
    let file = unique_temp_rs("spy_phase5_diag", src);
    let file_str = file.display().to_string();

    let err = check_file(&file, None).expect_err("type mismatch must fail check");
    match err {
        CompilerError::CargoFailed { stderr } => {
            assert!(
                stderr.contains(&format!("{file_str}:5:")),
                "expected source-mapped original file and line 5 in stderr, got:\n{stderr}"
            );
            assert!(
                !stderr.contains("--> src/main.rs:"),
                "temporary src/main.rs path should be rewritten to original SPY file:\n{stderr}"
            );
        }
        other => panic!("expected CargoFailed, got {other:?}"),
    }

    let _ = fs::remove_file(&file);
}

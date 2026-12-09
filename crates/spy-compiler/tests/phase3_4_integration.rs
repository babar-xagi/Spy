use std::path::PathBuf;
use std::process::Command;

use spy_codegen::CodegenError;
use spy_compiler::{
    build_file, check_file, inspect_environment, parse_and_translate, parse_file, run_file,
    BuildOptions, CompilerError,
};
use spy_parser::{BindingKind, PyAccessOp, PyExpr, PyExprStyle, StmtAst, TopLevelItem};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

#[test]
fn phase3_checks_builds_and_runs_python_objects_example() {
    let root = workspace_root();
    let example = root.join("examples/python_objects.rs");

    let artifact = check_file(&example, None).expect("python_objects.rs should pass check");
    assert!(artifact.requires_python_runtime);
    assert_eq!(artifact.python_imports.len(), 2);

    let out_bin = std::env::temp_dir().join(format!("spy-py-objects-{}", std::process::id()));
    let build_res = build_file(
        &example,
        &BuildOptions {
            release: false,
            output: Some(out_bin.clone()),
            edition: None,
        },
    )
    .expect("python_objects.rs should build");
    assert!(build_res.output_binary.is_file());

    let direct_out = Command::new(&out_bin)
        .output()
        .expect("built SPY Phase 3 binary should run directly via embedded rpath");
    assert!(
        direct_out.status.success(),
        "direct run failed: {}",
        String::from_utf8_lossy(&direct_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&direct_out.stdout);
    assert!(stdout.contains("mean=25.00"));
    assert!(stdout.contains("scores[2]=30"));
    assert!(stdout.contains("tail=[20, 30, 40]"));
    assert!(stdout.contains("\"engine\": \"SPY\""));
    assert!(stdout.contains("KeyError"));
    let _ = std::fs::remove_file(&out_bin);

    let code = run_file(&example, &BuildOptions::default(), &[]).expect("run_file should succeed");
    assert_eq!(code, 0);
}

#[test]
fn phase4_parses_mixed_syntax_example_into_full_ast() {
    let root = workspace_root();
    let example = root.join("examples/mixed_syntax.rs");

    let parsed = parse_file(&example).expect("examples/mixed_syntax.rs should parse cleanly");
    assert!(parsed.has_main_fn);
    assert_eq!(parsed.python_imports.len(), 3);
    assert_eq!(parsed.ast.python_dicts.len(), 2);
    assert_eq!(parsed.ast.python_lists.len(), 4);
    assert!(!parsed.ast.phase4_syntax_nodes.is_empty());

    // Confirm `fn calculate` + `fn main` are both recognized in top-level AST
    let fn_names: Vec<&str> = parsed
        .ast
        .items
        .iter()
        .filter_map(|item| match item {
            TopLevelItem::Function(f) => Some(f.name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(fn_names, vec!["calculate", "main"]);

    // Confirm `main` detects Python bindings, slicing, attr access, and kwargs
    let main_fn = parsed
        .ast
        .items
        .iter()
        .find_map(|item| match item {
            TopLevelItem::Function(f) if f.name == "main" => Some(f),
            _ => None,
        })
        .unwrap();

    let py_vars: Vec<&str> = main_fn
        .statements
        .iter()
        .filter_map(|s| match s {
            StmtAst::Let(l) if l.binding_kind == BindingKind::PythonObject => Some(l.name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        py_vars,
        vec!["df", "maximum", "shape", "first_two", "array", "avg", "summary", "encoded"]
    );

    assert!(parsed.ast.python_exprs.iter().any(|e| {
        matches!(e, PyExpr::ObjectExpr(o)
            if o.style == PyExprStyle::PythonSyntax
                && o.ops.iter().any(|op| matches!(op, PyAccessOp::Slice { .. })))
    }));

    // Codegen should report a structured Phase 5 lowering diagnostic rather than forwarding invalid Rust
    let err = parse_and_translate(&example).expect_err("Phase 4 syntax requires Phase 5 codegen");
    match err {
        CompilerError::Codegen(CodegenError::UnsupportedPhase4Syntax { kind, .. }) => {
            assert_eq!(kind, "Python object expression");
        }
        other => panic!("expected UnsupportedPhase4Syntax, got {other:?}"),
    }

    // Verify doctor environment detects host Rust/C/Python toolchains cleanly
    let env = inspect_environment();
    assert!(env.rust.rustc.is_some());
}

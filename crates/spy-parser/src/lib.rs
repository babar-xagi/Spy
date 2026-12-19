pub mod ast;
pub mod lexer;
pub mod parser;

pub use ast::{
    BindingKind, BlockKind, FunctionAst, LetStmtAst, LineIndex, Location, ParsedProgram,
    Phase4SyntaxNode, ProgramAst, PyAccessOp, PyCallArg, PyDictEntry, PyDictLiteral, PyExpr,
    PyExprStyle, PyIdentOrigin, PyListLiteral, PyObjectExpr, PySubscriptItem, PythonImport,
    PythonImportStatement, RustItemKind, Span, StmtAst, TopLevelItem,
};
pub use lexer::{tokenize, SingleQuoteKind, Token, TokenKind};
pub use parser::parse_source;

use thiserror::Error;

/// Errors emitted during lexing or parsing a SPY `.rs` source file.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ParseError {
    #[error("lexical error at {location}: unexpected token `{snippet}`")]
    LexError { location: Location, snippet: String },

    #[error("syntax error at {location}: {message}")]
    SyntaxError { location: Location, message: String },
}

impl ParseError {
    /// Returns the 1-based line and column where this error occurred.
    pub fn location(&self) -> Location {
        match self {
            Self::LexError { location, .. } | Self::SyntaxError { location, .. } => *location,
        }
    }

    /// Formats a multi-line compiler diagnostic with source context and caret indicator.
    pub fn format_diagnostic(&self, source: &str, file_label: Option<&str>) -> String {
        let loc = self.location();
        let index = LineIndex::new(source);
        let line_text = index.line_text(source, loc.line);
        let file = file_label.unwrap_or("<input>");
        let line_num = loc.line.to_string();
        let gutter = " ".repeat(line_num.len());
        let caret_pad = " ".repeat(loc.column.saturating_sub(1));
        format!(
            "error: {self}\n {gutter}--> {file}:{loc}\n {gutter} |\n {line_num} | {line_text}\n {gutter} | {caret_pad}^"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexes_rust_lifetimes_and_chars_distinctly() {
        let src = r#"
            fn pick<'a>(s: &'a str, c: char) -> char {
                let quote = '\'';
                let nl = '\n';
                let _ = quote;
                let _ = nl;
                let _ = s;
                c
            }
        "#;
        let (tokens, _) = tokenize(src).expect("should tokenize cleanly");
        assert!(tokens.iter().any(|t| {
            t.kind == TokenKind::CharOrLifetime(SingleQuoteKind::Lifetime)
                && t.lexeme(src) == "'a"
        }));
        assert!(tokens.iter().any(|t| {
            t.kind == TokenKind::CharOrLifetime(SingleQuoteKind::CharLit)
                && t.lexeme(src) == "'\\''"
        }));
    }

    #[test]
    fn lexes_raw_strings_nested_comments_and_ranges() {
        let src = r##"
            /* outer /* inner */ comment */
            fn main() {
                let raw = r#"hello "world""#;
                for i in 0..10 {
                    let _ = (raw, i);
                }
            }
        "##;
        let program = parse_source(src).expect("should parse cleanly");
        assert!(program.has_main_fn);
        assert!(program
            .tokens
            .iter()
            .any(|t| t.kind == TokenKind::RawStringLit));
        assert!(program.tokens.iter().any(|t| t.kind == TokenKind::DotDot));
        assert!(program.ast.phase4_syntax_nodes.is_empty());
    }

    #[test]
    fn detects_python_imports_and_aliases() {
        let src = r#"
            use std::collections::HashMap;
            use python::pandas as pd;
            use python::os::path as ospath;
            use python::math;
            use python::{json, sys as pysys, urllib::parse as urlparse};

            fn main() -> Result<(), Box<dyn std::error::Error>> {
                Ok(())
            }
        "#;
        let program = parse_source(src).expect("should parse python imports");
        assert_eq!(program.rust_use_count, 1);
        assert_eq!(program.python_imports.len(), 6);
        assert_eq!(program.python_imports[0].module_path, vec!["pandas"]);
        assert_eq!(program.python_imports[0].alias, "pd");
        assert_eq!(program.python_imports[1].module_path, vec!["os", "path"]);
        assert_eq!(program.python_imports[1].alias, "ospath");
        assert_eq!(program.python_imports[2].module_path, vec!["math"]);
        assert_eq!(program.python_imports[2].alias, "math");
        assert_eq!(program.python_imports[3].alias, "json");
        assert_eq!(program.python_imports[4].alias, "pysys");
        assert_eq!(program.python_imports[5].module_path, vec!["urllib", "parse"]);
        assert_eq!(program.python_imports[5].alias, "urlparse");
        assert!(program.main_body_open_brace.is_some());
    }

    #[test]
    fn parses_roadmap_mixed_pandas_numpy_and_rust_ast() {
        let src = r#"
use python::pandas as pd;
use python::numpy as np;

fn calculate(n: u64) -> u64 {
    let mut total = 0;
    for i in 0..n {
        total += i;
    }
    total
}

fn main() {
    let df = pd.DataFrame({
        "A": [1, 2, 3],
        "B": [4, 5, 6]
    });

    let maximum = df["B"].max();
    let shape = df.shape;
    let array = np.array([10, 20, 30]);
    let avg = np.mean([10, 20, 30]);
    let result = calculate(100_000_000);

    println!("Maximum: {} Shape: {} Array: {} Avg: {} Result: {}", maximum, shape, array, avg, result);
}
"#;
        let program = parse_source(src).expect("roadmap mixed syntax should parse cleanly");
        assert_eq!(program.python_imports.len(), 2);
        assert_eq!(program.ast.items.len(), 4); // 2 python imports + calculate + main
        assert_eq!(program.ast.python_dicts.len(), 1);
        assert_eq!(program.ast.python_dicts[0].entries.len(), 2);
        assert_eq!(program.ast.python_lists.len(), 4); // [1,2,3], [4,5,6], [10,20,30], [10,20,30]
        assert_eq!(program.ast.python_exprs.len(), 5);
        assert_eq!(program.ast.phase4_syntax_nodes.len(), 5);

        // Verify `main` bindings distinguish Python objects from Rust values
        let main_fn = program
            .ast
            .items
            .iter()
            .find_map(|item| match item {
                TopLevelItem::Function(f) if f.name == "main" => Some(f),
                _ => None,
            })
            .expect("main fn should exist in AST");

        let let_bindings: Vec<&LetStmtAst> = main_fn
            .statements
            .iter()
            .filter_map(|s| match s {
                StmtAst::Let(l) => Some(l),
                _ => None,
            })
            .collect();
        assert_eq!(let_bindings.len(), 6);
        assert_eq!(let_bindings[0].name, "df");
        assert_eq!(let_bindings[0].binding_kind, BindingKind::PythonObject);
        assert_eq!(let_bindings[1].name, "maximum");
        assert_eq!(let_bindings[1].binding_kind, BindingKind::PythonObject);
        assert_eq!(let_bindings[2].name, "shape");
        assert_eq!(let_bindings[2].binding_kind, BindingKind::PythonObject);
        assert_eq!(let_bindings[5].name, "result");
        assert_eq!(let_bindings[5].binding_kind, BindingKind::Rust);

        // Verify `df["B"].max()` chain structure
        match let_bindings[1].init_python.as_ref().unwrap() {
            PyExpr::ObjectExpr(obj) => {
                assert_eq!(obj.style, PyExprStyle::PythonSyntax);
                assert_eq!(obj.ops.len(), 2);
                assert!(matches!(obj.ops[0], PyAccessOp::Index { .. }));
                assert!(matches!(
                    obj.ops[1],
                    PyAccessOp::MethodCall { ref name, ref args, .. } if name == "max" && args.is_empty()
                ));
            }
            other => panic!("expected PyObjectExpr, got {other:?}"),
        }

        // Verify `df.shape` attribute access
        match let_bindings[2].init_python.as_ref().unwrap() {
            PyExpr::ObjectExpr(obj) => {
                assert_eq!(obj.ops.len(), 1);
                assert!(matches!(obj.ops[0], PyAccessOp::Attr { ref name, .. } if name == "shape"));
            }
            other => panic!("expected PyObjectExpr, got {other:?}"),
        }

        let rendered = program.format_ast();
        assert!(rendered.contains("PyDict"));
        assert!(rendered.contains("PyList"));
        assert!(rendered.contains(".MethodCall"));
    }

    #[test]
    fn parses_python_kwargs_slices_nested_dicts_and_rust_values() {
        let src = r#"
use python::json;
use python::pandas as pd;

fn main() {
    let numbers = vec![10, 20, 30];
    let payload = {
        "Numbers": numbers,
        "meta": {"empty": None, "ok": true, "neg": -5}
    };
    let df = pd.DataFrame(payload);
    let head = df["Numbers"][0:2];
    let dumped = json.dumps(payload, sort_keys=true, indent=2);
    let _ = (head, dumped);
}
"#;
        let program = parse_source(src).expect("nested dict, slice, and kwargs should parse");
        assert_eq!(program.ast.python_dicts.len(), 2);

        // Check slice op on `df["Numbers"][0:2]`
        let slice_expr = program
            .ast
            .python_exprs
            .iter()
            .find(|e| matches!(e, PyExpr::ObjectExpr(o) if o.ops.iter().any(|op| matches!(op, PyAccessOp::Slice { .. }))))
            .expect("should parse Python slice op");
        assert!(slice_expr.uses_phase4_syntax());

        // Check keyword arguments on `json.dumps(payload, sort_keys=true, indent=2)`
        let dumps_expr = program
            .ast
            .python_exprs
            .iter()
            .find_map(|e| match e {
                PyExpr::ObjectExpr(o) => o.ops.iter().find_map(|op| match op {
                    PyAccessOp::MethodCall { name, args, .. } if name == "dumps" => Some(args),
                    _ => None,
                }),
                _ => None,
            })
            .expect("should parse json.dumps method call");
        assert_eq!(dumps_expr.len(), 3);
        assert!(matches!(dumps_expr[0], PyCallArg::Positional(_)));
        assert!(matches!(dumps_expr[1], PyCallArg::Keyword { ref name, .. } if name == "sort_keys"));
        assert!(matches!(dumps_expr[2], PyCallArg::Keyword { ref name, .. } if name == "indent"));
    }

    #[test]
    fn keeps_phase3_runtime_bridge_calls_valid_and_respects_shadowing() {
        let src = r#"
use python::math;

fn helper(math: i64) -> i64 {
    let arr: [i64; 3] = [1, 2, 3];
    let block_val = {
        let x = math + arr[0];
        x
    };
    block_val
}

fn main() -> spy_runtime::SpyResult<()> {
    let root: f64 = math.call::<_, f64>("sqrt", (144.0,))?;
    let m = math.module()?;
    let _ = (root, m, helper(5));
    Ok(())
}
"#;
        let program = parse_source(src).expect("Phase 1-3 Rust bridge code should parse cleanly");
        assert!(
            program.ast.phase4_syntax_nodes.is_empty(),
            "Phase 1-3 Rust bridge calls and Rust arrays/blocks must not be misclassified as Phase 4 sugar: {:?}",
            program.ast.phase4_syntax_nodes
        );
    }

    #[test]
    fn reports_rich_syntax_errors_with_locations() {
        let bad_dict = "use python::pandas as pd;\nfn main() {\n    let df = pd.DataFrame({\"A\" [1, 2]});\n}\n";
        let err = parse_source(bad_dict).expect_err("missing colon in dict should fail");
        assert_eq!(err.location().line, 3);
        let rendered = err.format_diagnostic(bad_dict, Some("bad.rs"));
        assert!(rendered.contains("bad.rs:3:"));
        assert!(rendered.contains('^'));

        let bad_kwarg = "use python::json;\nfn main() {\n    let s = json.dumps(indent=2, 42);\n}\n";
        let err = parse_source(bad_kwarg).expect_err("positional after kwarg should fail");
        assert!(err.to_string().contains("positional argument cannot follow keyword argument"));

        let bad_slice = "use python::numpy as np;\nfn main() {\n    let a = np.array([1, 2]);\n    let b = a[1:2:3:4];\n}\n";
        let err = parse_source(bad_slice).expect_err("triple colon slice should fail");
        assert!(err.to_string().contains("at most two `:`"));
    }

    #[test]
    fn parses_phase5_assignments_double_colon_slices_typed_lets_and_spy_params() {
        let src = r#"
use python::math;

fn helper(data: &spy_runtime::SpyObject) -> Vec<i64> {
    let rev: Vec<i64> = data["scores"][::-1];
    let step2: Vec<i64> = data["scores"][1::2];
    let _ = step2;
    rev
}

fn main() -> spy_runtime::SpyResult<()> {
    let d = {"scores": [1, 2, 3, 4]};
    d["extra"] = [9, 10];
    let root: f64 = math.sqrt(16.0)?;
    let chained = d["scores"][0].as_i64()? + 1;
    let formatted = format!("v={}", d["extra"][-1]);
    let _ = (helper(&d), root, chained, formatted);
    Ok(())
}
"#;
        let program = parse_source(src).expect("Phase 5 constructs should parse cleanly");

        let helper_fn = program
            .ast
            .items
            .iter()
            .find_map(|i| match i {
                TopLevelItem::Function(f) if f.name == "helper" => Some(f),
                _ => None,
            })
            .unwrap();
        // `rev: Vec<i64>` and `step2: Vec<i64>` are extracted to Rust, so binding_kind == Rust
        let rev_let = match &helper_fn.statements[0] {
            StmtAst::Let(l) => l,
            other => panic!("expected Let, got {other:?}"),
        };
        assert_eq!(rev_let.binding_kind, BindingKind::Rust);
        match rev_let.init_python.as_ref().unwrap() {
            PyExpr::ObjectExpr(obj) => {
                assert!(matches!(
                    obj.ops.last(),
                    Some(PyAccessOp::Slice {
                        start: None,
                        stop: None,
                        step: Some(_),
                        ..
                    })
                ));
            }
            other => panic!("expected slice ObjectExpr, got {other:?}"),
        }

        let main_fn = program
            .ast
            .items
            .iter()
            .find_map(|i| match i {
                TopLevelItem::Function(f) if f.name == "main" => Some(f),
                _ => None,
            })
            .unwrap();
        assert!(matches!(
            main_fn.statements[1],
            StmtAst::PythonAssign { .. }
        ));
        let root_let = match &main_fn.statements[2] {
            StmtAst::Let(l) => l,
            other => panic!("expected Let, got {other:?}"),
        };
        assert!(program.has_trailing_try(root_let.init_python.as_ref().unwrap().span()));
        assert_eq!(root_let.binding_kind, BindingKind::Rust);

        // `format!("v={}", d["extra"][-1])` embedded python inside Rust let initializer
        let fmt_let = match &main_fn.statements[4] {
            StmtAst::Let(l) => l,
            other => panic!("expected Let, got {other:?}"),
        };
        assert_eq!(fmt_let.embedded_python.len(), 1);
    }

    #[test]
    fn parses_phase6_return_types_tuple_unpack_bare_coercion_and_py_for_loops() {
        let src = r#"
use python::statistics as stats;

fn py_mean(nums: &[f64]) -> f64 {
    stats.mean(nums)
}

fn main() {
    let payload = {"tags": ["a", "b"], "pair": ("x", 42)};
    let pair = payload["pair"];
    let (k_py, v_py) = pair;
    let (k_rs, v_rs): (String, i64) = pair;
    for tag in payload["tags"] {
        let up: String = tag.upper();
        let _ = up;
    }
    let _ = (py_mean(&[1.0, 2.0]), k_py.upper(), v_py, k_rs, v_rs);
}
"#;
        let program = parse_source(src).expect("Phase 6 interop syntax should parse cleanly");

        let mean_fn = program
            .ast
            .items
            .iter()
            .find_map(|i| match i {
                TopLevelItem::Function(f) if f.name == "py_mean" => Some(f),
                _ => None,
            })
            .unwrap();
        assert_eq!(mean_fn.return_type.as_deref(), Some("f64"));

        let main_fn = program
            .ast
            .items
            .iter()
            .find_map(|i| match i {
                TopLevelItem::Function(f) if f.name == "main" => Some(f),
                _ => None,
            })
            .unwrap();
        // `let (k_py, v_py) = pair;` -> bare PythonVariable init_python, binding_kind == PythonObject
        let unpack_py = match &main_fn.statements[2] {
            StmtAst::Let(l) => l,
            other => panic!("expected Let, got {other:?}"),
        };
        assert_eq!(unpack_py.binding_kind, BindingKind::PythonObject);
        assert!(matches!(
            unpack_py.init_python,
            Some(PyExpr::Ident {
                origin: PyIdentOrigin::PythonVariable,
                ..
            })
        ));
        // `let (k_rs, v_rs): (String, i64) = pair;` -> binding_kind == Rust
        let unpack_rs = match &main_fn.statements[3] {
            StmtAst::Let(l) => l,
            other => panic!("expected Let, got {other:?}"),
        };
        assert_eq!(unpack_rs.binding_kind, BindingKind::Rust);
        assert!(matches!(
            unpack_rs.init_python,
            Some(PyExpr::Ident {
                origin: PyIdentOrigin::PythonVariable,
                ..
            })
        ));
        // Inside `for tag in payload["tags"]`, `tag.upper()` is parsed as Python syntax
        match &main_fn.statements[4] {
            StmtAst::Block {
                kind: BlockKind::For,
                statements,
                ..
            } => {
                let inner_let = match &statements[0] {
                    StmtAst::Let(l) => l,
                    other => panic!("expected inner Let, got {other:?}"),
                };
                assert!(inner_let.init_python.is_some());
            }
            other => panic!("expected For block, got {other:?}"),
        }
    }

    #[test]
    fn parses_phase7_pandas_numpy_binary_ops_unary_tilde_and_multi_axis_subscripts() {
        let src = r#"
use python::pandas as pd;
use python::numpy as np;

fn main() {
    let df = pd.DataFrame({"A": [1, 2, 3], "B": [4, 5, 6]});
    df["C"] = df["A"] + df["B"] * 2;
    let high = df[df["B"] > 4];
    let band = df[(df["A"] >= 2) & (df["B"] <= 6)];
    let inv = df[~(df["A"] == 1)];
    let slice_col = df.loc[0:2, "A"];
    let cell = df.iloc[1, 1];
    df.loc[0, "A"] = 99;
    let mat = np.array([[1, 2], [3, 4]]);
    let col1 = mat[:, 1];
    let _ = (high, band, inv, slice_col, cell, col1);
}
"#;
        let program = parse_source(src).expect("Phase 7 Pandas/NumPy syntax should parse cleanly");
        let main_fn = program
            .ast
            .items
            .iter()
            .find_map(|i| match i {
                TopLevelItem::Function(f) if f.name == "main" => Some(f),
                _ => None,
            })
            .unwrap();

        // Check `df["C"] = df["A"] + df["B"] * 2;` parses with `*` tighter than `+`
        match &main_fn.statements[1] {
            StmtAst::PythonAssign { value, .. } => match value {
                PyExpr::Binary { op, right, .. } => {
                    assert_eq!(op, "+");
                    assert!(matches!(right.as_ref(), PyExpr::Binary { op, .. } if op == "*"));
                }
                other => panic!("expected Binary +, got {other:?}"),
            },
            other => panic!("expected PythonAssign, got {other:?}"),
        }

        // Check `df.loc[0:2, "A"]` parses as MultiIndex with 2 axes (Slice + Index)
        match &main_fn.statements[5] {
            StmtAst::Let(l) => match l.init_python.as_ref().unwrap() {
                PyExpr::ObjectExpr(obj) => match obj.ops.last().unwrap() {
                    PyAccessOp::MultiIndex { items, .. } => {
                        assert_eq!(items.len(), 2);
                        assert!(matches!(items[0], PySubscriptItem::Slice { .. }));
                        assert!(matches!(items[1], PySubscriptItem::Index(_)));
                    }
                    other => panic!("expected MultiIndex, got {other:?}"),
                },
                other => panic!("expected ObjectExpr, got {other:?}"),
            },
            other => panic!("expected Let, got {other:?}"),
        }

        // Check `df.loc[0, "A"] = 99;` parses as PythonAssign ending with MultiIndex
        assert!(matches!(
            &main_fn.statements[7],
            StmtAst::PythonAssign { target, .. }
                if matches!(target.ops.last(), Some(PyAccessOp::MultiIndex { .. }))
        ));
    }
}

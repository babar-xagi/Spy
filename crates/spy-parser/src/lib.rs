pub mod ast;
pub mod lexer;
pub mod parser;

pub use ast::{
    BindingKind, BlockKind, FunctionAst, LetStmtAst, LineIndex, Location, ParsedProgram,
    Phase4SyntaxNode, ProgramAst, PyAccessOp, PyCallArg, PyDictEntry, PyDictLiteral, PyExpr,
    PyExprStyle, PyIdentOrigin, PyListLiteral, PyObjectExpr, PythonImport, PythonImportStatement,
    RustItemKind, Span, StmtAst, TopLevelItem,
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
}

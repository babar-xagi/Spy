pub mod sourcemap;

pub use sourcemap::{SourceMap, SourceMapping};

use std::collections::HashSet;

use spy_parser::{
    BlockKind, LetStmtAst, LineIndex, Location, ParsedProgram, PyAccessOp, PyCallArg, PyExpr,
    PyIdentOrigin, PyObjectExpr, PySubscriptItem, PythonImport, Span, StmtAst, TopLevelItem,
};
use thiserror::Error;

/// Options controlling SPY Rust code generation and source map metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodegenOptions {
    /// Display path or filename recorded in generated source maps and runtime diagnostics.
    pub source_name: Option<String>,
    /// Virtual environment `site-packages` directories to activate automatically at `main()` startup.
    pub venv_site_packages: Vec<String>,
    /// Defer importing top-level `use python::...;` modules (and initializing CPython) until
    /// each module is first accessed at runtime (`spy run --lazy` / `spy build --lazy`).
    pub lazy_imports: bool,
}

/// Generated Rust output from a parsed SPY program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedArtifact {
    pub rust_source: String,
    pub requires_python_runtime: bool,
    pub python_imports: Vec<PythonImport>,
    pub lowered_expr_count: usize,
    pub source_map: SourceMap,
}

/// Errors emitted when translating SPY syntax into valid Rust code.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CodegenError {
    #[error("duplicate Python import binding `{alias}` at {location}")]
    DuplicatePythonAlias { alias: String, location: Location },

    #[error("invalid Python assignment target `{snippet}` at {location}: target must end with index (`obj[k]`) or attribute (`obj.attr`)")]
    InvalidPythonAssignment { snippet: String, location: Location },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LowerOutput {
    SpyObject,
    ExtractRust,
    ExtractFastVec,
    TupleSpyObjects(usize),
}

struct PendingEdit {
    kind: &'static str,
    span: Span,
    replacement: String,
    snippet: String,
}

/// Translates a parsed SPY unit into valid Rust code backed by `spy_runtime`.
///
/// Pure Rust programs are preserved verbatim so `rustc` diagnostics align 1:1.
/// Programs with `use python::...;` declarations and/or Phase 4–5 Python-style syntax
/// lower imports into lock-free `spy_runtime::LazyPyModule` statics and lower mixed
/// Python expressions into single-GIL `spy_runtime::SpyRuntime::session` blocks while
/// preserving 1:1 line alignment and building a [`SourceMap`].
pub fn generate_rust(program: &ParsedProgram) -> Result<GeneratedArtifact, CodegenError> {
    generate_rust_with_options(program, &CodegenOptions::default())
}

/// Translates a parsed SPY unit into valid Rust code with explicit [`CodegenOptions`].
pub fn generate_rust_with_options(
    program: &ParsedProgram,
    options: &CodegenOptions,
) -> Result<GeneratedArtifact, CodegenError> {
    let has_python_syntax = !program.ast.phase4_syntax_nodes.is_empty();
    if program.python_imports.is_empty() && !has_python_syntax {
        return Ok(GeneratedArtifact {
            rust_source: program.source.clone(),
            requires_python_runtime: false,
            python_imports: Vec::new(),
            lowered_expr_count: 0,
            source_map: SourceMap::new(options.source_name.clone()),
        });
    }

    let mut seen_aliases = HashSet::new();
    for imp in &program.python_imports {
        if !seen_aliases.insert(imp.alias.clone()) {
            return Err(CodegenError::DuplicatePythonAlias {
                alias: imp.alias.clone(),
                location: program.location_of(imp.span),
            });
        }
    }

    let mut edits: Vec<PendingEdit> = Vec::new();
    let mut lowered_expr_count = 0usize;

    // 1. Lower all `use python::...;` statements (top-level and local) into static LazyPyModule bindings.
    for stmt in &program.python_import_statements {
        let original = &program.source[stmt.span.start..stmt.span.end];
        let original_newlines = original.bytes().filter(|&b| b == b'\n').count();
        let mut emitted = stmt
            .imports
            .iter()
            .map(|imp| {
                let dotted = imp.dotted_name();
                format!(
                    "#[allow(non_upper_case_globals, dead_code)] static {alias}: spy_runtime::LazyPyModule = spy_runtime::LazyPyModule::new({dotted:?});",
                    alias = imp.alias,
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        for _ in 0..original_newlines {
            emitted.push('\n');
        }
        edits.push(PendingEdit {
            kind: "Python import",
            span: stmt.span,
            replacement: emitted,
            snippet: summarize_snippet(original),
        });
    }

    // 2. Configure build-time virtualenv `site-packages` (if any) and eagerly preload
    //    top-level `use python::...;` bindings at `fn main()` entry.
    if let Some(brace_end) = program.main_body_open_brace {
        let mut startup_parts: Vec<String> = Vec::new();
        if !options.venv_site_packages.is_empty() {
            let dirs = options
                .venv_site_packages
                .iter()
                .map(|d| format!("{d:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            startup_parts.push(format!("spy_runtime::configure_site_packages(&[{dirs}]);"));
        }
        if !options.lazy_imports {
            let top_level_refs: Vec<String> = program
                .python_imports
                .iter()
                .filter(|imp| imp.span.start < brace_end)
                .map(|imp| format!("&{}", imp.alias))
                .collect();
            if !top_level_refs.is_empty() {
                startup_parts.push(format!(
                    "spy_runtime::preload_lazy_or_exit(&[{}]);",
                    top_level_refs.join(", ")
                ));
            }
        }
        if !startup_parts.is_empty() {
            let injected = format!(" {}", startup_parts.join(" "));
            edits.push(PendingEdit {
                kind: "Python preload",
                span: Span::new(brace_end, brace_end),
                replacement: injected,
                snippet: if options.lazy_imports {
                    "configure_site_packages (lazy)".to_owned()
                } else {
                    "preload_lazy_or_exit".to_owned()
                },
            });
        }
    }

    // 3. Lower Phase 5–9 Python-style expressions, assignments, and typed conversions across all functions.
    let source_label = options.source_name.as_deref().unwrap_or("<input>");
    for item in &program.ast.items {
        if let TopLevelItem::Function(func) = item {
            collect_stmt_edits(
                program,
                &func.statements,
                func.return_type.as_deref(),
                true,
                false,
                source_label,
                &mut edits,
                &mut lowered_expr_count,
            )?;
        }
    }

    let (rust_source, source_map) =
        apply_edits_with_sourcemap(program, edits, options.source_name.clone());

    Ok(GeneratedArtifact {
        rust_source,
        requires_python_runtime: true,
        python_imports: program.python_imports.clone(),
        lowered_expr_count,
        source_map,
    })
}

#[allow(clippy::too_many_arguments)]
fn collect_stmt_edits(
    program: &ParsedProgram,
    stmts: &[StmtAst],
    fn_return_type: Option<&str>,
    in_tail_position: bool,
    inside_gil_loop: bool,
    source_label: &str,
    edits: &mut Vec<PendingEdit>,
    lowered_count: &mut usize,
) -> Result<(), CodegenError> {
    let last_idx = stmts.len().saturating_sub(1);
    for (idx, stmt) in stmts.iter().enumerate() {
        let is_tail_stmt = in_tail_position && idx == last_idx;
        match stmt {
            StmtAst::PythonImport(_) => {}
            StmtAst::Let(let_stmt) => {
                collect_let_edits(program, let_stmt, source_label, edits, lowered_count)?;
            }
            StmtAst::PythonAssign {
                target,
                value,
                ..
            } => {
                let expr_span = Span::new(target.span.start, value.span().end);
                let has_try = program.has_trailing_try(expr_span);
                let lowered = lower_python_assign(
                    program,
                    target,
                    value,
                    expr_span,
                    !has_try,
                    source_label,
                )?;
                edits.push(lowered);
                *lowered_count += 1;
            }
            StmtAst::PythonExpr { expr, has_semi, .. } => {
                if expr.uses_phase4_syntax() {
                    let has_try = program.has_trailing_try(expr.span());
                    let (output, wrap_unwrap) = if is_tail_stmt && !*has_semi {
                        analyze_type_annotation(fn_return_type, false, has_try)
                    } else {
                        (LowerOutput::SpyObject, !has_try)
                    };
                    edits.push(lower_root_py_expr(
                        program,
                        expr,
                        output,
                        wrap_unwrap,
                        source_label,
                    )?);
                    *lowered_count += 1;
                }
            }
            StmtAst::MacroCall {
                embedded_python, ..
            }
            | StmtAst::RustStmt {
                embedded_python, ..
            } => {
                for expr in embedded_python {
                    if expr.uses_phase4_syntax() {
                        let has_try = program.has_trailing_try(expr.span());
                        edits.push(lower_root_py_expr(
                            program,
                            expr,
                            LowerOutput::SpyObject,
                            !has_try,
                            source_label,
                        )?);
                        *lowered_count += 1;
                    }
                }
            }
            StmtAst::Block {
                kind,
                span,
                header_python,
                statements,
            } => {
                // Hoist a single RAII `GilGuard` around loops that invoke Python expressions
                // (when not already inside a hoisted loop and not spawning threads/detaching),
                // turning 100k GIL acquire/release pairs into 1 while keeping `break`/`continue`/`return` valid.
                let is_loop = matches!(kind, BlockKind::For | BlockKind::While | BlockKind::Loop);
                let hoist_gil = is_loop
                    && !inside_gil_loop
                    && header_python.is_empty()
                    && stmts_contain_lowered_python(statements)
                    && {
                        let raw = &program.source[span.start..span.end];
                        (raw.starts_with("for ")
                            || raw.starts_with("while ")
                            || raw.starts_with("loop ")
                            || raw.starts_with("loop{"))
                            && !raw.contains("thread")
                            && !raw.contains("spawn")
                            && !raw.contains("detach")
                    };
                if hoist_gil {
                    edits.push(PendingEdit {
                        kind: "GIL loop guard",
                        span: Span::new(span.start, span.start),
                        replacement: "{ let __spy_gil = spy_runtime::GilGuard::acquire(); ".to_owned(),
                        snippet: "GilGuard::acquire (loop)".to_owned(),
                    });
                }
                for expr in header_python {
                    if expr.uses_phase4_syntax() {
                        let has_try = program.has_trailing_try(expr.span());
                        edits.push(lower_root_py_expr(
                            program,
                            expr,
                            LowerOutput::SpyObject,
                            !has_try,
                            source_label,
                        )?);
                        *lowered_count += 1;
                    }
                }
                let block_tail_propagates = is_tail_stmt
                    && matches!(kind, BlockKind::Plain | BlockKind::If | BlockKind::Else)
                    || (in_tail_position
                        && *kind == BlockKind::If
                        && matches!(
                            stmts.get(idx + 1),
                            Some(StmtAst::Block {
                                kind: BlockKind::Else,
                                ..
                            })
                        )
                        && idx + 1 == last_idx);
                collect_stmt_edits(
                    program,
                    statements,
                    fn_return_type,
                    block_tail_propagates,
                    inside_gil_loop || hoist_gil,
                    source_label,
                    edits,
                    lowered_count,
                )?;
                if hoist_gil {
                    edits.push(PendingEdit {
                        kind: "GIL loop guard end",
                        span: Span::new(span.end, span.end),
                        replacement: " }".to_owned(),
                        snippet: "drop(GilGuard)".to_owned(),
                    });
                }
            }
            StmtAst::Return {
                python_expr,
                embedded_python,
                ..
            } => {
                if let Some(expr) = python_expr
                    && expr.uses_phase4_syntax()
                {
                    let has_try = program.has_trailing_try(expr.span());
                    let (output, wrap_unwrap) =
                        analyze_type_annotation(fn_return_type, false, has_try);
                    edits.push(lower_root_py_expr(
                        program,
                        expr,
                        output,
                        wrap_unwrap,
                        source_label,
                    )?);
                    *lowered_count += 1;
                }
                for expr in embedded_python {
                    if expr.uses_phase4_syntax() {
                        let has_try = program.has_trailing_try(expr.span());
                        edits.push(lower_root_py_expr(
                            program,
                            expr,
                            LowerOutput::SpyObject,
                            !has_try,
                            source_label,
                        )?);
                        *lowered_count += 1;
                    }
                }
            }
        }
    }
    Ok(())
}

fn stmts_contain_lowered_python(stmts: &[StmtAst]) -> bool {
    for stmt in stmts {
        match stmt {
            StmtAst::PythonImport(_) => {}
            StmtAst::Let(l) => {
                if l.init_python.as_ref().is_some_and(PyExpr::uses_phase4_syntax)
                    || l.embedded_python.iter().any(PyExpr::uses_phase4_syntax)
                {
                    return true;
                }
            }
            StmtAst::PythonAssign { .. } => return true,
            StmtAst::PythonExpr { expr, .. } if expr.uses_phase4_syntax() => return true,
            StmtAst::PythonExpr { .. } => {}
            StmtAst::MacroCall {
                embedded_python, ..
            }
            | StmtAst::RustStmt {
                embedded_python, ..
            } => {
                if embedded_python.iter().any(PyExpr::uses_phase4_syntax) {
                    return true;
                }
            }
            StmtAst::Block {
                header_python,
                statements,
                ..
            } => {
                if header_python.iter().any(PyExpr::uses_phase4_syntax)
                    || stmts_contain_lowered_python(statements)
                {
                    return true;
                }
            }
            StmtAst::Return {
                python_expr,
                embedded_python,
                ..
            } => {
                if python_expr.as_ref().is_some_and(PyExpr::uses_phase4_syntax)
                    || embedded_python.iter().any(PyExpr::uses_phase4_syntax)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn collect_let_edits(
    program: &ParsedProgram,
    let_stmt: &LetStmtAst,
    source_label: &str,
    edits: &mut Vec<PendingEdit>,
    lowered_count: &mut usize,
) -> Result<(), CodegenError> {
    if let Some(expr) = &let_stmt.init_python
        && (expr.uses_phase4_syntax()
            || matches!(
                expr,
                PyExpr::Ident {
                    origin: PyIdentOrigin::PythonVariable,
                    ..
                }
            ))
    {
        let span = expr.span();
        let trailing = program.source[span.end..let_stmt.span.end].trim();
        let has_trailing_rust = !matches!(trailing, "" | ";" | "?" | "?;");
        let has_try = program.has_trailing_try(span);
        let (output_mode, wrap_unwrap) = if let_stmt.type_annotation.is_none()
            && !has_trailing_rust
            && let Some(arity) = tuple_pattern_arity(&let_stmt.name)
        {
            (LowerOutput::TupleSpyObjects(arity), !has_try)
        } else {
            analyze_type_annotation(
                let_stmt.type_annotation.as_deref(),
                has_trailing_rust,
                has_try,
            )
        };
        edits.push(lower_root_py_expr(
            program,
            expr,
            output_mode,
            wrap_unwrap,
            source_label,
        )?);
        *lowered_count += 1;
    }

    for expr in &let_stmt.embedded_python {
        if expr.uses_phase4_syntax() {
            let has_try = program.has_trailing_try(expr.span());
            edits.push(lower_root_py_expr(
                program,
                expr,
                LowerOutput::SpyObject,
                !has_try,
                source_label,
            )?);
            *lowered_count += 1;
        }
    }

    Ok(())
}

fn tuple_pattern_arity(pattern: &str) -> Option<usize> {
    let trimmed = pattern.trim();
    let inner = trimmed.strip_prefix('(')?.strip_suffix(')')?;
    if inner.contains('(') || inner.contains('[') || inner.contains('{') {
        return None;
    }
    let count = inner
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .count();
    if count >= 2 { Some(count) } else { None }
}

fn analyze_type_annotation(
    ty: Option<&str>,
    has_trailing_rust: bool,
    has_try: bool,
) -> (LowerOutput, bool) {
    if has_trailing_rust {
        return (LowerOutput::SpyObject, !has_try);
    }
    let Some(raw_ty) = ty else {
        return (LowerOutput::SpyObject, !has_try);
    };
    let trimmed = raw_ty.trim();
    if trimmed == "()" || is_spy_object_type(trimmed) {
        return (LowerOutput::SpyObject, !has_try);
    }
    if let Some(inner_ok) = extract_result_ok_type(trimmed) {
        if has_try {
            return (extract_mode_for_type(inner_ok), false);
        }
        let output = if is_spy_object_type(inner_ok) {
            LowerOutput::SpyObject
        } else {
            extract_mode_for_type(inner_ok)
        };
        return (output, false);
    }
    (extract_mode_for_type(trimmed), !has_try)
}

fn extract_mode_for_type(ty: &str) -> LowerOutput {
    let trimmed = ty.trim().replace(' ', "");
    if matches!(
        trimmed.as_str(),
        "Vec<f64>"
            | "Vec<i64>"
            | "Vec<f32>"
            | "Vec<i32>"
            | "Vec<u64>"
            | "Vec<u8>"
            | "std::vec::Vec<f64>"
            | "std::vec::Vec<i64>"
            | "std::vec::Vec<f32>"
            | "std::vec::Vec<i32>"
            | "std::vec::Vec<u64>"
            | "std::vec::Vec<u8>"
    ) {
        LowerOutput::ExtractFastVec
    } else {
        LowerOutput::ExtractRust
    }
}

fn is_spy_object_type(ty: &str) -> bool {
    let trimmed = ty.trim();
    trimmed == "SpyObject" || trimmed.ends_with("::SpyObject")
}

fn extract_result_ok_type(ty: &str) -> Option<&str> {
    let trimmed = ty.trim();
    let rest = trimmed
        .strip_prefix("SpyResult<")
        .or_else(|| trimmed.strip_prefix("spy_runtime::SpyResult<"))
        .or_else(|| trimmed.strip_prefix("Result<"))
        .or_else(|| trimmed.strip_prefix("std::result::Result<"))?;
    let inner = rest.strip_suffix('>')?;
    // Split top-level generic arguments on `,` respecting nested `<...>` and `(...)`.
    let mut angle = 0usize;
    let mut paren = 0usize;
    for (idx, ch) in inner.char_indices() {
        match ch {
            '<' => angle += 1,
            '>' => angle = angle.saturating_sub(1),
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            ',' if angle == 0 && paren == 0 => return Some(inner[..idx].trim()),
            _ => {}
        }
    }
    Some(inner.trim())
}

fn lower_root_py_expr(
    program: &ParsedProgram,
    expr: &PyExpr,
    output: LowerOutput,
    wrap_unwrap_or_exit: bool,
    source_label: &str,
) -> Result<PendingEdit, CodegenError> {
    let span = expr.span();
    let original = &program.source[span.start..span.end];
    let original_newlines = original.bytes().filter(|&b| b == b'\n').count();
    let snippet = summarize_snippet(original);
    let loc = program.location_of(span);
    let loc_label = format!("{source_label}:{loc}");

    let mut emitter = PyEmitter::new();
    let mut stmts = Vec::new();
    let val_expr = emitter.emit_expr(expr, &mut stmts)?;
    let final_expr = match output {
        LowerOutput::SpyObject => format!("Ok(__spy.wrap({val_expr}))"),
        LowerOutput::ExtractRust => format!("__spy.extract({val_expr})"),
        LowerOutput::ExtractFastVec => format!("__spy.extract_vec({val_expr})"),
        LowerOutput::TupleSpyObjects(arity) => {
            let elems = vec!["spy_runtime::SpyObject"; arity].join(", ");
            format!("__spy.extract::<({elems})>({val_expr})")
        }
    };

    let body = if stmts.is_empty() {
        final_expr
    } else {
        format!("{} {final_expr}", stmts.join(" "))
    };

    let session_call = format!("spy_runtime::SpyRuntime::session(|__spy| {{ {body} }})");
    let mut replacement = if wrap_unwrap_or_exit {
        format!("spy_runtime::unwrap_or_exit({session_call}, {loc_label:?}, {snippet:?})")
    } else {
        session_call
    };
    for _ in 0..original_newlines {
        replacement.push('\n');
    }

    let kind = match expr {
        PyExpr::Dict(_) => "Python dictionary literal",
        PyExpr::List(_) => "Python list literal",
        PyExpr::NoneLit { .. } => "Python `None` literal",
        PyExpr::ObjectExpr(_) => "Python object expression",
        PyExpr::Ident { .. } => "Python value conversion",
        _ => "Python expression",
    };

    Ok(PendingEdit {
        kind,
        span,
        replacement,
        snippet,
    })
}

fn lower_python_assign(
    program: &ParsedProgram,
    target: &PyObjectExpr,
    value: &PyExpr,
    expr_span: Span,
    wrap_unwrap_or_exit: bool,
    source_label: &str,
) -> Result<PendingEdit, CodegenError> {
    let original = &program.source[expr_span.start..expr_span.end];
    let original_newlines = original.bytes().filter(|&b| b == b'\n').count();
    let snippet = summarize_snippet(original);
    let loc = program.location_of(expr_span);
    let loc_label = format!("{source_label}:{loc}");

    let Some((last_op, prefix_ops)) = target.ops.split_last() else {
        return Err(CodegenError::InvalidPythonAssignment {
            snippet,
            location: loc,
        });
    };

    let mut emitter = PyEmitter::new();
    let mut stmts = Vec::new();
    let mut receiver = emitter.emit_expr(&target.base, &mut stmts)?;
    receiver = emitter.bind_temp(receiver, &mut stmts);
    for op in prefix_ops {
        receiver = emitter.emit_access_op(&receiver, op, &mut stmts)?;
    }

    let rhs_expr = emitter.emit_expr(value, &mut stmts)?;
    match last_op {
        PyAccessOp::Index { key, .. } => {
            let key_expr = emitter.emit_expr(key, &mut stmts)?;
            stmts.push(format!("__spy.set_item(&{receiver}, {key_expr}, {rhs_expr})?;"));
        }
        PyAccessOp::MultiIndex { items, .. } => {
            let key_tuple = emitter.emit_multi_index_tuple(items, &mut stmts)?;
            stmts.push(format!(
                "__spy.set_item(&{receiver}, {key_tuple}, {rhs_expr})?;"
            ));
        }
        PyAccessOp::Attr { name, .. } => {
            stmts.push(format!(
                "__spy.setattr(&{receiver}, {name:?}, {rhs_expr})?;"
            ));
        }
        _ => {
            return Err(CodegenError::InvalidPythonAssignment {
                snippet,
                location: loc,
            });
        }
    }

    let body = format!("{} Ok(())", stmts.join(" "));
    let session_call = format!("spy_runtime::SpyRuntime::session(|__spy| {{ {body} }})");
    let mut replacement = if wrap_unwrap_or_exit {
        format!("spy_runtime::unwrap_or_exit({session_call}, {loc_label:?}, {snippet:?})")
    } else {
        session_call
    };
    for _ in 0..original_newlines {
        replacement.push('\n');
    }

    Ok(PendingEdit {
        kind: "Python assignment",
        span: expr_span,
        replacement,
        snippet,
    })
}

struct PyEmitter {
    next_id: usize,
}

impl PyEmitter {
    fn new() -> Self {
        Self { next_id: 0 }
    }

    fn fresh(&mut self) -> String {
        let id = self.next_id;
        self.next_id += 1;
        format!("__spy_v{id}")
    }

    fn bind_temp(&mut self, expr: String, stmts: &mut Vec<String>) -> String {
        if expr.starts_with("__spy_v") {
            return expr;
        }
        let var = self.fresh();
        stmts.push(format!("let {var} = {expr};"));
        var
    }

    fn emit_expr(&mut self, expr: &PyExpr, stmts: &mut Vec<String>) -> Result<String, CodegenError> {
        match expr {
            PyExpr::Ident { name, .. } => Ok(format!("__spy.val(&{name})?")),
            PyExpr::Int { raw, .. } => {
                let lit = format_int_literal(raw, false);
                Ok(format!("__spy.val(&({lit}))?"))
            }
            PyExpr::Float { raw, .. } => {
                let lit = format_float_literal(raw);
                Ok(format!("__spy.val(&({lit}))?"))
            }
            PyExpr::Bool { value, .. } => Ok(format!("__spy.val(&{value})?")),
            PyExpr::String { raw, .. } => Ok(format!("__spy.val(&{raw})?")),
            PyExpr::NoneLit { .. } => Ok("__spy.none()".to_owned()),
            PyExpr::RustExpr { source, .. } => Ok(format!("__spy.val(&({source}))?")),
            PyExpr::Unary { op, operand, .. } => {
                if op == "-" {
                    match operand.as_ref() {
                        PyExpr::Int { raw, .. } => {
                            let lit = format_int_literal(raw, true);
                            return Ok(format!("__spy.val(&(-{lit}))?"));
                        }
                        PyExpr::Float { raw, .. } => {
                            let lit = format_float_literal(raw);
                            return Ok(format!("__spy.val(&(-{lit}))?"));
                        }
                        _ => {}
                    }
                }
                let inner = self.emit_expr(operand, stmts)?;
                let inner_var = self.bind_temp(inner, stmts);
                let var = self.fresh();
                if op == "-" {
                    stmts.push(format!("let {var} = __spy.unary_neg_owned({inner_var})?;"));
                } else if op == "~" {
                    stmts.push(format!("let {var} = __spy.unary_invert_owned({inner_var})?;"));
                } else {
                    stmts.push(format!("let {var} = __spy.unary_not_owned({inner_var})?;"));
                }
                Ok(var)
            }
            PyExpr::Binary {
                op, left, right, ..
            } => {
                let l_expr = self.emit_expr(left, stmts)?;
                let l_var = self.bind_temp(l_expr, stmts);
                let r_expr = self.emit_expr(right, stmts)?;
                let r_var = self.bind_temp(r_expr, stmts);
                let var = self.fresh();
                if let Some(tag) = binop_variant(op) {
                    stmts.push(format!(
                        "let {var} = __spy.binop_op({l_var}, spy_runtime::SpyBinOp::{tag}, {r_var})?;"
                    ));
                } else {
                    stmts.push(format!(
                        "let {var} = __spy.binop(&{l_var}, {op:?}, &{r_var})?;"
                    ));
                }
                Ok(var)
            }
            PyExpr::List(list) => {
                if list.elements.is_empty() {
                    let var = self.fresh();
                    stmts.push(format!("let {var} = __spy.make_list(&[])?;"));
                    return Ok(var);
                }
                let mut elems = Vec::with_capacity(list.elements.len());
                for elem in &list.elements {
                    elems.push(self.emit_expr(elem, stmts)?);
                }
                let var = self.fresh();
                stmts.push(format!(
                    "let {var} = __spy.make_list(&[{}])?;",
                    elems.join(", ")
                ));
                Ok(var)
            }
            PyExpr::Tuple { elements, .. } => {
                if elements.is_empty() {
                    let var = self.fresh();
                    stmts.push(format!("let {var} = __spy.make_tuple(&[])?;"));
                    return Ok(var);
                }
                let mut elems = Vec::with_capacity(elements.len());
                for elem in elements {
                    elems.push(self.emit_expr(elem, stmts)?);
                }
                let var = self.fresh();
                stmts.push(format!(
                    "let {var} = __spy.make_tuple(&[{}])?;",
                    elems.join(", ")
                ));
                Ok(var)
            }
            PyExpr::Dict(dict) => {
                if dict.entries.is_empty() {
                    let var = self.fresh();
                    stmts.push(format!("let {var} = __spy.make_dict(&[])?;"));
                    return Ok(var);
                }
                let mut pairs = Vec::with_capacity(dict.entries.len());
                for entry in &dict.entries {
                    let k = self.emit_expr(&entry.key, stmts)?;
                    let v = self.emit_expr(&entry.value, stmts)?;
                    pairs.push(format!("({k}, {v})"));
                }
                let var = self.fresh();
                stmts.push(format!(
                    "let {var} = __spy.make_dict(&[{}])?;",
                    pairs.join(", ")
                ));
                Ok(var)
            }
            PyExpr::ObjectExpr(obj) => {
                // Fast inline-cached path for `static LazyPyModule` root calls & attributes
                // (e.g. `math.sqrt(x)`, `np.arange(...)`, `pd.DataFrame(...)`, `pl.col(...)`).
                if let PyExpr::Ident {
                    name: mod_name,
                    origin: PyIdentOrigin::PythonModule,
                    ..
                } = obj.base.as_ref()
                    && let Some((first_op, rest_ops)) = obj.ops.split_first()
                {
                    let mut cur = match first_op {
                        PyAccessOp::MethodCall { name, args, .. } => {
                            let (all_args, nargs, kw_names) = self.emit_vector_args(args, stmts)?;
                            let var = self.fresh();
                            let kw_expr = format_kwnames_expr(&kw_names);
                            stmts.push(format!(
                                "let {var} = {{ static __SPY_A: spy_runtime::CachedPyAttr = spy_runtime::CachedPyAttr::new(); __spy.call_mod_cached(&__SPY_A, &{mod_name}, {name:?}, &[{all_args}], {nargs}, {kw_expr})? }};",
                                all_args = all_args.join(", "),
                            ));
                            var
                        }
                        PyAccessOp::Attr { name, .. } => {
                            let var = self.fresh();
                            stmts.push(format!(
                                "let {var} = {{ static __SPY_A: spy_runtime::CachedPyAttr = spy_runtime::CachedPyAttr::new(); __spy.mod_attr_cached(&__SPY_A, &{mod_name}, {name:?})? }};",
                            ));
                            var
                        }
                        _ => {
                            let base_expr = self.emit_expr(&obj.base, stmts)?;
                            let base_var = self.bind_temp(base_expr, stmts);
                            self.emit_access_op(&base_var, first_op, stmts)?
                        }
                    };
                    for op in rest_ops {
                        cur = self.emit_access_op(&cur, op, stmts)?;
                    }
                    return Ok(cur);
                }

                let mut cur = self.emit_expr(&obj.base, stmts)?;
                cur = self.bind_temp(cur, stmts);
                for op in &obj.ops {
                    cur = self.emit_access_op(&cur, op, stmts)?;
                }
                Ok(cur)
            }
        }
    }

    fn emit_access_op(
        &mut self,
        receiver: &str,
        op: &PyAccessOp,
        stmts: &mut Vec<String>,
    ) -> Result<String, CodegenError> {
        let var = self.fresh();
        match op {
            PyAccessOp::Attr { name, .. } => {
                stmts.push(format!(
                    "let {var} = {{ static __SPY_S: spy_runtime::CachedPyStr = spy_runtime::CachedPyStr::new(); __spy.getattr_cached({receiver}, &__SPY_S, {name:?})? }};"
                ));
            }
            PyAccessOp::Index { key, .. } => {
                let key_expr = self.emit_expr(key, stmts)?;
                stmts.push(format!(
                    "let {var} = __spy.get_item_owned({receiver}, {key_expr})?;"
                ));
            }
            PyAccessOp::Slice {
                start, stop, step, ..
            } => {
                let s = match start {
                    Some(e) => format!("Some({})", self.emit_expr(e, stmts)?),
                    None => "None".to_owned(),
                };
                let e = match stop {
                    Some(e) => format!("Some({})", self.emit_expr(e, stmts)?),
                    None => "None".to_owned(),
                };
                let st = match step {
                    Some(e) => format!("Some({})", self.emit_expr(e, stmts)?),
                    None => "None".to_owned(),
                };
                stmts.push(format!(
                    "let {var} = __spy.slice_owned({receiver}, {s}, {e}, {st})?;"
                ));
            }
            PyAccessOp::MultiIndex { items, .. } => {
                let key_tuple = self.emit_multi_index_tuple(items, stmts)?;
                stmts.push(format!(
                    "let {var} = __spy.get_item_owned({receiver}, {key_tuple})?;"
                ));
            }
            PyAccessOp::MethodCall { name, args, .. } => {
                let (all_args, nargs, kw_names) = self.emit_vector_args(args, stmts)?;
                let kw_expr = format_kwnames_expr(&kw_names);
                stmts.push(format!(
                    "let {var} = {{ static __SPY_S: spy_runtime::CachedPyStr = spy_runtime::CachedPyStr::new(); __spy.call_method_cached({receiver}, &__SPY_S, {name:?}, &[{all_args}], {nargs}, {kw_expr})? }};",
                    all_args = all_args.join(", "),
                ));
            }
            PyAccessOp::Call { args, .. } => {
                let (all_args, nargs, kw_names) = self.emit_vector_args(args, stmts)?;
                let kw_expr = format_kwnames_expr(&kw_names);
                stmts.push(format!(
                    "let {var} = __spy.call_vec_owned({receiver}, &[{all_args}], {nargs}, {kw_expr})?;",
                    all_args = all_args.join(", "),
                ));
            }
        }
        Ok(var)
    }

    fn emit_multi_index_tuple(
        &mut self,
        items: &[PySubscriptItem],
        stmts: &mut Vec<String>,
    ) -> Result<String, CodegenError> {
        let mut axes = Vec::with_capacity(items.len());
        for item in items {
            match item {
                PySubscriptItem::Index(expr) => {
                    axes.push(self.emit_expr(expr, stmts)?);
                }
                PySubscriptItem::Slice { start, stop, step } => {
                    let s = match start {
                        Some(e) => format!("Some({})", self.emit_expr(e, stmts)?),
                        None => "None".to_owned(),
                    };
                    let e = match stop {
                        Some(e) => format!("Some({})", self.emit_expr(e, stmts)?),
                        None => "None".to_owned(),
                    };
                    let st = match step {
                        Some(e) => format!("Some({})", self.emit_expr(e, stmts)?),
                        None => "None".to_owned(),
                    };
                    let var = self.fresh();
                    stmts.push(format!("let {var} = __spy.make_slice({s}, {e}, {st})?;"));
                    axes.push(var);
                }
            }
        }
        let tuple_var = self.fresh();
        stmts.push(format!(
            "let {tuple_var} = __spy.make_tuple(&[{}])?;",
            axes.join(", ")
        ));
        Ok(tuple_var)
    }

    /// Emits flattened PEP 590 vectorcall arguments: `(positional_then_kw_values, nargs, kw_names)`.
    fn emit_vector_args(
        &mut self,
        args: &[PyCallArg],
        stmts: &mut Vec<String>,
    ) -> Result<(Vec<String>, usize, Vec<String>), CodegenError> {
        let mut pos = Vec::new();
        let mut kw_vals = Vec::new();
        let mut kw_names = Vec::new();
        for arg in args {
            match arg {
                PyCallArg::Positional(expr) => {
                    pos.push(self.emit_expr(expr, stmts)?);
                }
                PyCallArg::Keyword { name, value, .. } => {
                    kw_vals.push(self.emit_expr(value, stmts)?);
                    kw_names.push(name.clone());
                }
            }
        }
        let nargs = pos.len();
        pos.extend(kw_vals);
        Ok((pos, nargs, kw_names))
    }
}

fn format_kwnames_expr(kw_names: &[String]) -> String {
    if kw_names.is_empty() {
        "None".to_owned()
    } else {
        let list = kw_names
            .iter()
            .map(|n| format!("{n:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{{ static __SPY_K: spy_runtime::CachedPyKwnames = spy_runtime::CachedPyKwnames::new(); Some((&__SPY_K, &[{list}][..])) }}"
        )
    }
}

fn binop_variant(op: &str) -> Option<&'static str> {
    match op {
        "+" => Some("Add"),
        "-" => Some("Sub"),
        "*" => Some("Mul"),
        "/" => Some("Div"),
        "%" => Some("Rem"),
        "&" => Some("BitAnd"),
        "|" => Some("BitOr"),
        "^" => Some("BitXor"),
        "==" => Some("Eq"),
        "!=" => Some("Ne"),
        "<" => Some("Lt"),
        "<=" => Some("Le"),
        ">" => Some("Gt"),
        ">=" => Some("Ge"),
        _ => None,
    }
}

fn format_int_literal(raw: &str, negated: bool) -> String {
    const INT_SUFFIXES: &[&str] = &[
        "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
    ];
    if INT_SUFFIXES.iter().any(|suf| raw.ends_with(suf)) {
        return raw.to_owned();
    }
    let clean: String = raw.chars().filter(|&c| c != '_').collect();
    let parsed = if let Some(hex) = clean.strip_prefix("0x").or_else(|| clean.strip_prefix("0X")) {
        u128::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = clean.strip_prefix("0b").or_else(|| clean.strip_prefix("0B")) {
        u128::from_str_radix(bin, 2).ok()
    } else if let Some(oct) = clean.strip_prefix("0o").or_else(|| clean.strip_prefix("0O")) {
        u128::from_str_radix(oct, 8).ok()
    } else {
        clean.parse::<u128>().ok()
    };

    let suffix = match parsed {
        Some(v) if negated && v <= (i64::MAX as u128) + 1 => "i64",
        Some(v) if !negated && v <= i64::MAX as u128 => "i64",
        Some(v) if !negated && v <= u64::MAX as u128 => "u64",
        _ => "i128",
    };
    format!("{raw}_{suffix}")
}

fn format_float_literal(raw: &str) -> String {
    if raw.ends_with("f32") || raw.ends_with("f64") {
        raw.to_owned()
    } else {
        format!("{raw}_f64")
    }
}

fn summarize_snippet(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= 72 {
        collapsed
    } else {
        let mut s: String = collapsed.chars().take(69).collect();
        s.push_str("...");
        s
    }
}

fn apply_edits_with_sourcemap(
    program: &ParsedProgram,
    mut edits: Vec<PendingEdit>,
    source_name: Option<String>,
) -> (String, SourceMap) {
    edits.sort_by_key(|e| (e.span.start, e.span.end));

    let source = &program.source;
    let mut out = String::with_capacity(source.len() + edits.len() * 96 + 256);
    let mut cursor = 0usize;
    let mut raw_mappings: Vec<(&'static str, Span, Span, String)> = Vec::with_capacity(edits.len());

    for edit in edits {
        debug_assert!(
            edit.span.start >= cursor,
            "overlapping codegen edit spans: cursor={cursor}, edit={:?}",
            edit.span
        );
        if edit.span.start < cursor {
            continue;
        }
        if edit.span.start > cursor {
            out.push_str(&source[cursor..edit.span.start]);
        }
        let gen_start = out.len();
        out.push_str(&edit.replacement);
        let gen_end = out.len();
        raw_mappings.push((
            edit.kind,
            edit.span,
            Span::new(gen_start, gen_end),
            edit.snippet,
        ));
        cursor = edit.span.end;
    }
    if cursor < source.len() {
        out.push_str(&source[cursor..]);
    }

    let gen_index = LineIndex::new(&out);
    let mut source_map = SourceMap::new(source_name);
    for (kind, orig_span, gen_span, snippet) in raw_mappings {
        let orig_end_off = orig_span.end.saturating_sub(1).max(orig_span.start);
        let gen_end_off = if gen_span.end > gen_span.start
            && out.as_bytes().get(gen_span.end - 1) == Some(&b'\n')
        {
            gen_span.end
        } else {
            gen_span.end.saturating_sub(1).max(gen_span.start)
        };
        source_map.mappings.push(SourceMapping {
            kind,
            original_span: orig_span,
            original_start: program.line_index.location(orig_span.start),
            original_end: program.line_index.location(orig_end_off),
            generated_span: gen_span,
            generated_start: gen_index.location(gen_span.start),
            generated_end: gen_index.location(gen_end_off),
            snippet,
        });
    }

    (out, source_map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use spy_parser::parse_source;

    #[test]
    fn preserves_pure_rust_source() {
        let src = "fn main() { println!(\"ok\"); }\n";
        let parsed = parse_source(src).unwrap();
        let artifact = generate_rust(&parsed).unwrap();
        assert_eq!(artifact.rust_source, src);
        assert!(!artifact.requires_python_runtime);
        assert_eq!(artifact.lowered_expr_count, 0);
        assert!(artifact.source_map.mappings.is_empty());
    }

    #[test]
    fn lowers_python_imports_and_preserves_line_numbers() {
        let src = "\
use python::math;
use python::{
    json,
    os::path as ospath,
};

fn main() {
    let _ = (math.name(), json.name(), ospath.name());
}
";
        let parsed = parse_source(src).unwrap();
        let artifact = generate_rust(&parsed).unwrap();
        assert!(artifact.requires_python_runtime);
        assert!(artifact.rust_source.contains(
            "static math: spy_runtime::LazyPyModule = spy_runtime::LazyPyModule::new(\"math\");"
        ));
        assert!(artifact.rust_source.contains(
            "static ospath: spy_runtime::LazyPyModule = spy_runtime::LazyPyModule::new(\"os.path\");"
        ));
        assert!(artifact
            .rust_source
            .contains("spy_runtime::preload_lazy_or_exit(&[&math, &json, &ospath]);"));
        assert_eq!(
            src.lines().count(),
            artifact.rust_source.lines().count(),
            "line numbers must align 1:1 after codegen"
        );
    }

    #[test]
    fn rejects_duplicate_python_aliases() {
        let src = "use python::math as m;\nuse python::json as m;\nfn main() {}\n";
        let parsed = parse_source(src).unwrap();
        let err = generate_rust(&parsed).unwrap_err();
        assert!(err.to_string().contains("duplicate Python import binding `m`"));
    }

    #[test]
    fn lowers_roadmap_mixed_syntax_and_preserves_line_alignment() {
        let src = r#"use python::pandas as pd;
use python::numpy as np;
use python::json;

fn calculate(n: u64) -> u64 {
    (0..n).sum()
}

fn main() {
    let df = pd.DataFrame({
        "A": [1, 2, 3],
        "B": [4, 5, 6]
    });

    let maximum = df["B"].max();
    let shape = df.shape;
    let first_two = df["A"][0:2];
    let array = np.array([10, 20, 30]);
    let summary = {
        "max": maximum,
        "native_sum": calculate(100)
    };
    let encoded = json.dumps(summary, sort_keys=true, indent=2);
    println!("{} {} {} {} {}", maximum, shape, first_two, array, encoded);
}
"#;
        let parsed = parse_source(src).unwrap();
        let artifact = generate_rust_with_options(
            &parsed,
            &CodegenOptions {
                source_name: Some("examples/mixed_syntax.rs".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(artifact.requires_python_runtime);
        assert_eq!(artifact.lowered_expr_count, 7);
        assert_eq!(
            src.lines().count(),
            artifact.rust_source.lines().count(),
            "line numbers must stay 1:1 after Phase 5 lowering"
        );
        assert!(artifact.rust_source.contains("make_dict"));
        assert!(artifact.rust_source.contains("make_list"));
        assert!(artifact.rust_source.contains("call_mod_cached(&__SPY_A, &pd, \"DataFrame\""));
        assert!(artifact.rust_source.contains("call_method_cached(__spy_v1, &__SPY_S, \"max\""));
        assert!(artifact.rust_source.contains("getattr_cached(__spy_v0, &__SPY_S, \"shape\")"));
        assert!(artifact.rust_source.contains("__spy.slice_owned(__spy_v1, Some(__spy.val(&(0_i64))?), Some(__spy.val(&(2_i64))?), None)"));
        assert!(artifact.rust_source.contains("\"sort_keys\", \"indent\""));
        assert!(artifact.rust_source.contains("__spy.val(&true)?"));
        assert!(artifact.rust_source.contains("__spy.val(&(2_i64))?"));
        assert!(artifact.rust_source.contains("examples/mixed_syntax.rs:10:14"));
        assert!(!artifact.source_map.mappings.is_empty());
        assert!(artifact
            .source_map
            .lookup_generated_line(15)
            .is_some_and(|m| m.snippet.contains("df[\"B\"].max()")));
    }

    #[test]
    fn lowers_typed_extractions_try_operator_and_assignments() {
        let src = r#"use python::math;

fn run() -> spy_runtime::SpyResult<()> {
    let root: f64 = math.sqrt(144.0)?;
    let d = {"a": [1, 2, 3]};
    d["b"] = [4, 5];
    let nums: Vec<i64> = d["b"][0:2];
    let raw: spy_runtime::SpyObject = d["a"];
    let res: spy_runtime::SpyResult<f64> = math.sqrt(-1.0);
    let _ = (root, nums, raw, res);
    Ok(())
}
"#;
        let parsed = parse_source(src).unwrap();
        let artifact = generate_rust(&parsed).unwrap();

        // `let root: f64 = math.sqrt(144.0)?;` -> extracts directly and keeps user `?`, no unwrap_or_exit
        let line_root = artifact.rust_source.lines().nth(3).unwrap();
        assert!(line_root.contains("__spy.extract("));
        assert!(!line_root.contains("unwrap_or_exit"));
        assert!(line_root.trim_end().ends_with("?;"));

        // `d["b"] = [4, 5];` -> set_item
        let line_assign = artifact.rust_source.lines().nth(5).unwrap();
        assert!(line_assign.contains("__spy.set_item("));

        // `let nums: Vec<i64> = d["b"][0:2];` -> uses fast `extract_vec` buffer path with unwrap_or_exit
        let line_nums = artifact.rust_source.lines().nth(6).unwrap();
        assert!(line_nums.contains("__spy.extract_vec("));
        assert!(line_nums.contains("unwrap_or_exit"));

        // `let raw: spy_runtime::SpyObject = d["a"];` -> wraps SpyObject
        let line_raw = artifact.rust_source.lines().nth(7).unwrap();
        assert!(line_raw.contains("Ok(__spy.wrap("));

        // `let res: spy_runtime::SpyResult<f64> = math.sqrt(-1.0);` -> returns SpyResult directly
        let line_res = artifact.rust_source.lines().nth(8).unwrap();
        assert!(line_res.contains("__spy.extract("));
        assert!(!line_res.contains("unwrap_or_exit"));
    }

    #[test]
    fn rewrites_compiler_stderr_using_source_map() {
        let src = "use python::math;\nfn main() {\n    let x: String = math.sqrt(144.0);\n    let _ = x;\n}\n";
        let parsed = parse_source(src).unwrap();
        let artifact = generate_rust_with_options(
            &parsed,
            &CodegenOptions {
                source_name: Some("demo.rs".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();

        let fake_stderr = "error[E0277]: trait bound error\n --> src/main.rs:3:21\n  |\n3 | let x: String = ...;\n";
        let rewritten = artifact.source_map.rewrite_compiler_stderr(
            fake_stderr,
            &["src/main.rs"],
            src,
            "demo.rs",
        );
        assert!(rewritten.contains("--> demo.rs:3:21"));
        assert!(rewritten.contains("lowered by SPY from Python object expression"));
        assert!(rewritten.contains("math.sqrt(144.0)"));
    }

    #[test]
    fn lowers_phase6_function_returns_tuple_destructure_and_bare_var_extraction() {
        let src = r#"use python::statistics as stats;

fn py_mean(nums: &[f64]) -> f64 {
    stats.mean(nums)
}

fn try_mean(nums: &[f64]) -> spy_runtime::SpyResult<f64> {
    stats.mean(nums)
}

fn main() {
    let pair = {"p": (1, "ok")}["p"];
    let (a, b) = pair;
    let (x, y): (i64, String) = pair;
    let _ = (py_mean(&[1.0]), try_mean(&[2.0]), a, b, x, y);
}
"#;
        let parsed = parse_source(src).unwrap();
        let artifact = generate_rust(&parsed).unwrap();

        let line_py_mean = artifact.rust_source.lines().nth(3).unwrap();
        assert!(line_py_mean.contains("__spy.extract("));
        assert!(line_py_mean.contains("unwrap_or_exit"));

        let line_try_mean = artifact.rust_source.lines().nth(7).unwrap();
        assert!(line_try_mean.contains("__spy.extract("));
        assert!(!line_try_mean.contains("unwrap_or_exit"));

        let line_tuple_spy = artifact.rust_source.lines().nth(12).unwrap();
        assert!(line_tuple_spy.contains("__spy.extract::<(spy_runtime::SpyObject, spy_runtime::SpyObject)>"));

        let line_tuple_rust = artifact.rust_source.lines().nth(13).unwrap();
        assert!(line_tuple_rust.contains("__spy.extract(__spy.val(&pair)?)"));
    }

    #[test]
    fn lowers_phase7_binary_ops_multi_axis_indexing_and_venv_site_packages() {
        let src = r#"use python::pandas as pd;

fn main() {
    let df = pd.DataFrame({"A": [1, 2], "B": [3, 4]});
    let filtered = df[(df["A"] >= 1) & (df["B"] <= 4)];
    let col = df.loc[0:1, "A"];
    df.loc[0, "A"] = 99;
    let _ = (filtered, col);
}
"#;
        let parsed = parse_source(src).unwrap();
        let artifact = generate_rust_with_options(
            &parsed,
            &CodegenOptions {
                source_name: Some("pd_demo.rs".to_owned()),
                venv_site_packages: vec!["/tmp/demo/.venv/lib/python3.15/site-packages".to_owned()],
                lazy_imports: false,
            },
        )
        .unwrap();

        assert!(artifact
            .rust_source
            .contains("spy_runtime::configure_site_packages(&[\"/tmp/demo/.venv/lib/python3.15/site-packages\"]);"));
        assert!(artifact.rust_source.contains("__spy.binop_op("));
        assert!(artifact.rust_source.contains("SpyBinOp::Ge"));
        assert!(artifact.rust_source.contains("SpyBinOp::BitAnd"));
        assert!(artifact.rust_source.contains("__spy.make_slice("));
        assert!(artifact.rust_source.contains("__spy.make_tuple("));
        assert!(artifact.rust_source.contains("__spy.set_item("));
        assert_eq!(src.lines().count(), artifact.rust_source.lines().count());
    }

    #[test]
    fn lowers_phase9_inline_caches_fast_vec_loop_gil_and_lazy_imports() {
        let src = r#"use python::math;
use python::numpy as np;

fn main() {
    let mut total = 0.0f64;
    for i in 1..=10 {
        let s: f64 = math.sqrt(i as f64);
        total += s;
    }
    let vals: Vec<f64> = np.arange(4, dtype=np.float64);
    let _ = (total, vals);
}
"#;
        let parsed = parse_source(src).unwrap();
        let artifact = generate_rust_with_options(
            &parsed,
            &CodegenOptions {
                source_name: Some("opt.rs".to_owned()),
                venv_site_packages: Vec::new(),
                lazy_imports: true,
            },
        )
        .unwrap();

        assert!(!artifact.rust_source.contains("preload_lazy_or_exit"));
        assert!(artifact.rust_source.contains("GilGuard::acquire()"));
        assert!(artifact.rust_source.contains("CachedPyAttr"));
        assert!(artifact.rust_source.contains("CachedPyKwnames"));
        assert!(artifact.rust_source.contains("call_mod_cached"));
        assert!(artifact.rust_source.contains("mod_attr_cached"));
        assert!(artifact.rust_source.contains("__spy.extract_vec("));
        assert_eq!(src.lines().count(), artifact.rust_source.lines().count());
    }
}

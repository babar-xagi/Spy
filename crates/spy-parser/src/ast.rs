use std::fmt;

/// Byte range in a source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
}

/// 1-based line and column location in a source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    pub line: usize,
    pub column: usize,
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.column)
    }
}

/// Precomputed line-start byte offsets for fast span-to-location lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineIndex {
    line_starts: Vec<usize>,
}

impl LineIndex {
    /// Builds a `LineIndex` from source text.
    pub fn new(source: &str) -> Self {
        let mut line_starts = vec![0];
        for (idx, byte) in source.bytes().enumerate() {
            if byte == b'\n' {
                line_starts.push(idx + 1);
            }
        }
        Self { line_starts }
    }

    /// Resolves a byte offset to a 1-based line and column.
    pub fn location(&self, offset: usize) -> Location {
        let line_idx = self
            .line_starts
            .partition_point(|&start| start <= offset)
            .saturating_sub(1);
        let line_start = self.line_starts[line_idx];
        Location {
            line: line_idx + 1,
            column: offset.saturating_sub(line_start) + 1,
        }
    }

    /// Returns the raw text of a 1-based line number (without trailing newline).
    pub fn line_text<'a>(&self, source: &'a str, line: usize) -> &'a str {
        if line == 0 || line > self.line_starts.len() {
            return "";
        }
        let start = self.line_starts[line - 1];
        let end = self
            .line_starts
            .get(line)
            .copied()
            .unwrap_or(source.len());
        source[start..end].trim_end_matches(['\r', '\n'])
    }
}

/// A parsed `use python::...` import binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonImport {
    pub module_path: Vec<String>,
    pub alias: String,
    pub span: Span,
}

impl PythonImport {
    /// Returns the Python dotted module path (e.g. `"os.path"`).
    pub fn dotted_name(&self) -> String {
        self.module_path.join(".")
    }
}

/// A complete `use python::...;` statement spanning from `use` through `;`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonImportStatement {
    pub span: Span,
    pub imports: Vec<PythonImport>,
}

/// Classification of a top-level native Rust item recognized by the SPY parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RustItemKind {
    Struct,
    Enum,
    Impl,
    Trait,
    Mod,
    Const,
    Static,
    TypeAlias,
    MacroInvocation,
}

impl RustItemKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Impl => "impl",
            Self::Trait => "trait",
            Self::Mod => "mod",
            Self::Const => "const",
            Self::Static => "static",
            Self::TypeAlias => "type",
            Self::MacroInvocation => "macro",
        }
    }
}

/// Top-level items inside a SPY `.rs` program AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopLevelItem {
    PythonImport(PythonImportStatement),
    RustUse {
        path: String,
        span: Span,
    },
    Function(FunctionAst),
    RustItem {
        kind: RustItemKind,
        name: Option<String>,
        span: Span,
    },
}

/// A parsed Rust function item containing mixed Rust and Python statements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionAst {
    pub name: String,
    pub is_pub: bool,
    pub params_span: Span,
    pub return_type: Option<String>,
    pub body_span: Span,
    pub body_open_brace: usize,
    pub statements: Vec<StmtAst>,
    pub span: Span,
}

/// Tracked origin of a local binding inside a function scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingKind {
    /// Standard Rust variable (`let total = 0;`).
    Rust,
    /// Imported Python module (`use python::pandas as pd;`).
    PythonModule,
    /// Variable bound to a Python-style expression (`let df = pd.DataFrame(...);`).
    PythonObject,
}

/// Kind of nested lexical block inside a function body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Plain,
    If,
    Else,
    For,
    While,
    Loop,
    Match,
}

impl BlockKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Plain => "block",
            Self::If => "if",
            Self::Else => "else",
            Self::For => "for",
            Self::While => "while",
            Self::Loop => "loop",
            Self::Match => "match",
        }
    }
}

/// A parsed `let [mut] <name> [: <ty>] = <init>;` statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LetStmtAst {
    pub name: String,
    pub mutable: bool,
    pub type_annotation: Option<String>,
    pub binding_kind: BindingKind,
    pub init_python: Option<PyExpr>,
    pub embedded_python: Vec<PyExpr>,
    pub init_span: Option<Span>,
    pub span: Span,
}

/// Statements inside a function or nested block body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StmtAst {
    PythonImport(PythonImportStatement),
    Let(LetStmtAst),
    PythonAssign {
        target: PyObjectExpr,
        value: PyExpr,
        has_semi: bool,
        span: Span,
    },
    PythonExpr {
        expr: PyExpr,
        has_semi: bool,
        span: Span,
    },
    MacroCall {
        name: String,
        span: Span,
        embedded_python: Vec<PyExpr>,
    },
    Block {
        kind: BlockKind,
        span: Span,
        header_python: Vec<PyExpr>,
        statements: Vec<StmtAst>,
    },
    Return {
        python_expr: Option<PyExpr>,
        embedded_python: Vec<PyExpr>,
        span: Span,
    },
    RustStmt {
        span: Span,
        embedded_python: Vec<PyExpr>,
    },
}

/// Origin of a base identifier referenced inside a Python expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PyIdentOrigin {
    PythonModule,
    PythonVariable,
    RustVariable,
}

/// Distinguishes Phase 4 Python-style sugar from Phase 1–3 explicit `spy_runtime` calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PyExprStyle {
    /// Python-style syntax (`pd.DataFrame({...})`, `df["B"].max()`, `df.shape`, `np.mean([10, 20])`).
    PythonSyntax,
    /// Explicit Rust bridge call on `LazyPyModule` (`math.call(...)`, `math.module()`, etc.).
    RuntimeBridgeApi,
}

/// A single `key: value` pair inside a Python dictionary literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyDictEntry {
    pub key: PyExpr,
    pub value: PyExpr,
    pub span: Span,
}

/// Python dictionary literal `{ "A": [1, 2, 3], "B": [4, 5, 6] }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyDictLiteral {
    pub entries: Vec<PyDictEntry>,
    pub span: Span,
}

/// Python list literal `[1, 2, 3]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyListLiteral {
    pub elements: Vec<PyExpr>,
    pub span: Span,
}

/// Positional or keyword argument inside a Python call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PyCallArg {
    Positional(PyExpr),
    Keyword {
        name: String,
        value: PyExpr,
        span: Span,
    },
}

/// One axis inside a comma-separated Python subscript (`df.loc[0:2, "A"]`, `arr[:, 1]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PySubscriptItem {
    Index(PyExpr),
    Slice {
        start: Option<Box<PyExpr>>,
        stop: Option<Box<PyExpr>>,
        step: Option<Box<PyExpr>>,
    },
}

/// Postfix operation chained onto a Python object expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PyAccessOp {
    /// Attribute access (`.shape`, `.pi`).
    Attr { name: String, span: Span },
    /// Direct call (`obj(a, b=1)`).
    Call { args: Vec<PyCallArg>, span: Span },
    /// Method call (`.DataFrame(...)`, `.max()`).
    MethodCall {
        name: String,
        args: Vec<PyCallArg>,
        span: Span,
    },
    /// Subscript index (`df["B"]`, `arr[0]`).
    Index { key: Box<PyExpr>, span: Span },
    /// Python slice (`arr[1:4]`, `arr[::2]`).
    Slice {
        start: Option<Box<PyExpr>>,
        stop: Option<Box<PyExpr>>,
        step: Option<Box<PyExpr>>,
        span: Span,
    },
    /// Multi-axis tuple subscript (`df.loc[0:2, "A"]`, `df.iloc[0, 1]`, `arr[:, 1]`).
    MultiIndex {
        items: Vec<PySubscriptItem>,
        span: Span,
    },
}

/// A chained Python object expression (`base` + 1 or more postfix operations).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyObjectExpr {
    pub base: Box<PyExpr>,
    pub ops: Vec<PyAccessOp>,
    pub style: PyExprStyle,
    pub span: Span,
}

/// Python-style expression AST node recognized by the Phase 4 SPY parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PyExpr {
    Ident {
        name: String,
        origin: PyIdentOrigin,
        span: Span,
    },
    Int {
        raw: String,
        span: Span,
    },
    Float {
        raw: String,
        span: Span,
    },
    Bool {
        value: bool,
        span: Span,
    },
    String {
        raw: String,
        span: Span,
    },
    NoneLit {
        span: Span,
    },
    RustExpr {
        source: String,
        span: Span,
    },
    Dict(PyDictLiteral),
    List(PyListLiteral),
    Tuple {
        elements: Vec<PyExpr>,
        span: Span,
    },
    Unary {
        op: String,
        operand: Box<PyExpr>,
        span: Span,
    },
    Binary {
        op: String,
        left: Box<PyExpr>,
        right: Box<PyExpr>,
        span: Span,
    },
    ObjectExpr(PyObjectExpr),
}

impl PyExpr {
    /// Returns the source span covering this Python expression.
    pub fn span(&self) -> Span {
        match self {
            Self::Ident { span, .. }
            | Self::Int { span, .. }
            | Self::Float { span, .. }
            | Self::Bool { span, .. }
            | Self::String { span, .. }
            | Self::NoneLit { span }
            | Self::RustExpr { span, .. }
            | Self::Tuple { span, .. }
            | Self::Unary { span, .. }
            | Self::Binary { span, .. } => *span,
            Self::Dict(d) => d.span,
            Self::List(l) => l.span,
            Self::ObjectExpr(o) => o.span,
        }
    }

    /// Returns `true` if this expression uses Phase 4–7 Python-style syntax that requires
    /// SPY code generation lowering rather than valid Rust `spy_runtime` calls.
    pub fn uses_phase4_syntax(&self) -> bool {
        match self {
            Self::Dict(_) | Self::List(_) | Self::NoneLit { .. } | Self::Binary { .. } => true,
            Self::ObjectExpr(obj) => obj.style == PyExprStyle::PythonSyntax,
            Self::Tuple { elements, .. } => elements.iter().any(Self::uses_phase4_syntax),
            Self::Unary { op, operand, .. } => {
                op == "~" || op == "not" || operand.uses_phase4_syntax()
            }
            Self::Ident { .. }
            | Self::Int { .. }
            | Self::Float { .. }
            | Self::Bool { .. }
            | Self::String { .. }
            | Self::RustExpr { .. } => false,
        }
    }
}

/// Summary marker for a Phase 4 Python-style syntax node requiring Phase 5 lowering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phase4SyntaxNode {
    pub kind: &'static str,
    pub snippet: String,
    pub span: Span,
}

/// Full mixed Rust + Python AST generated by the Phase 4 SPY parser.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProgramAst {
    pub items: Vec<TopLevelItem>,
    pub python_exprs: Vec<PyExpr>,
    pub python_dicts: Vec<PyDictLiteral>,
    pub python_lists: Vec<PyListLiteral>,
    pub phase4_syntax_nodes: Vec<Phase4SyntaxNode>,
}

/// Summary and full AST of a parsed `.rs` SPY source unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedProgram {
    pub source: String,
    pub line_index: LineIndex,
    pub tokens: Vec<crate::Token>,
    pub python_imports: Vec<PythonImport>,
    pub python_import_statements: Vec<PythonImportStatement>,
    pub rust_use_count: usize,
    pub has_main_fn: bool,
    pub main_body_open_brace: Option<usize>,
    pub ast: ProgramAst,
}

impl ParsedProgram {
    /// Resolves a span's starting position to a 1-based line and column.
    pub fn location_of(&self, span: Span) -> Location {
        self.line_index.location(span.start)
    }

    /// Slices the source text covered by `span`.
    pub fn slice(&self, span: Span) -> &str {
        &self.source[span.start..span.end]
    }

    /// Returns `true` if the token immediately following `span` is Rust's `?` try operator.
    pub fn has_trailing_try(&self, span: Span) -> bool {
        let idx = self.tokens.partition_point(|tok| tok.span.start < span.end);
        self.tokens
            .get(idx)
            .is_some_and(|tok| tok.kind == crate::TokenKind::Question)
    }

    /// Renders a human-readable tree view of the parsed AST for `spy ast`.
    pub fn format_ast(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "ProgramAst (items={}, python_imports={}, python_exprs={}, dicts={}, lists={}, phase4_nodes={})\n",
            self.ast.items.len(),
            self.python_imports.len(),
            self.ast.python_exprs.len(),
            self.ast.python_dicts.len(),
            self.ast.python_lists.len(),
            self.ast.phase4_syntax_nodes.len(),
        ));
        for item in &self.ast.items {
            match item {
                TopLevelItem::PythonImport(stmt) => {
                    let loc = self.location_of(stmt.span);
                    for imp in &stmt.imports {
                        out.push_str(&format!(
                            "  PythonImport @ {loc}: {} as {}\n",
                            imp.dotted_name(),
                            imp.alias
                        ));
                    }
                }
                TopLevelItem::RustUse { path, span } => {
                    out.push_str(&format!(
                        "  RustUse @ {}: {path}\n",
                        self.location_of(*span)
                    ));
                }
                TopLevelItem::RustItem { kind, name, span } => {
                    let label = name.as_deref().unwrap_or("<anon>");
                    out.push_str(&format!(
                        "  RustItem({}) @ {}: {label}\n",
                        kind.label(),
                        self.location_of(*span)
                    ));
                }
                TopLevelItem::Function(func) => {
                    let vis = if func.is_pub { "pub fn" } else { "fn" };
                    out.push_str(&format!(
                        "  Function @ {}: {vis} {}\n",
                        self.location_of(func.span),
                        func.name
                    ));
                    for stmt in &func.statements {
                        format_stmt(&mut out, self, stmt, 4);
                    }
                }
            }
        }
        out
    }
}

fn format_stmt(out: &mut String, prog: &ParsedProgram, stmt: &StmtAst, indent: usize) {
    let pad = " ".repeat(indent);
    match stmt {
        StmtAst::PythonImport(imp_stmt) => {
            let loc = prog.location_of(imp_stmt.span);
            for imp in &imp_stmt.imports {
                out.push_str(&format!(
                    "{pad}PythonImport @ {loc}: {} as {}\n",
                    imp.dotted_name(),
                    imp.alias
                ));
            }
        }
        StmtAst::Let(let_stmt) => {
            let loc = prog.location_of(let_stmt.span);
            let mut_kw = if let_stmt.mutable { "mut " } else { "" };
            let kind = match let_stmt.binding_kind {
                BindingKind::Rust => "Rust",
                BindingKind::PythonModule => "PythonModule",
                BindingKind::PythonObject => "PythonObject",
            };
            out.push_str(&format!(
                "{pad}Let @ {loc}: {mut_kw}{} [{}]\n",
                let_stmt.name, kind
            ));
            if let Some(py) = &let_stmt.init_python {
                format_py_expr(out, prog, py, indent + 2);
            }
            for py in &let_stmt.embedded_python {
                format_py_expr(out, prog, py, indent + 2);
            }
        }
        StmtAst::PythonAssign {
            target,
            value,
            span,
            ..
        } => {
            out.push_str(&format!("{pad}PythonAssign @ {}\n", prog.location_of(*span)));
            format_py_expr(out, prog, &PyExpr::ObjectExpr(target.clone()), indent + 2);
            out.push_str(&format!("{pad}  =\n"));
            format_py_expr(out, prog, value, indent + 2);
        }
        StmtAst::PythonExpr { expr, span, .. } => {
            out.push_str(&format!("{pad}PythonExprStmt @ {}\n", prog.location_of(*span)));
            format_py_expr(out, prog, expr, indent + 2);
        }
        StmtAst::MacroCall {
            name,
            span,
            embedded_python,
        } => {
            out.push_str(&format!(
                "{pad}MacroCall @ {}: {name}!\n",
                prog.location_of(*span)
            ));
            for py in embedded_python {
                format_py_expr(out, prog, py, indent + 2);
            }
        }
        StmtAst::Block {
            kind,
            span,
            header_python,
            statements,
        } => {
            out.push_str(&format!(
                "{pad}Block({}) @ {}\n",
                kind.label(),
                prog.location_of(*span)
            ));
            for py in header_python {
                format_py_expr(out, prog, py, indent + 2);
            }
            for inner in statements {
                format_stmt(out, prog, inner, indent + 2);
            }
        }
        StmtAst::Return {
            python_expr,
            embedded_python,
            span,
        } => {
            out.push_str(&format!("{pad}Return @ {}\n", prog.location_of(*span)));
            if let Some(py) = python_expr {
                format_py_expr(out, prog, py, indent + 2);
            }
            for py in embedded_python {
                format_py_expr(out, prog, py, indent + 2);
            }
        }
        StmtAst::RustStmt {
            span,
            embedded_python,
        } => {
            let snippet = prog.slice(*span).lines().next().unwrap_or("").trim();
            out.push_str(&format!(
                "{pad}RustStmt @ {}: {snippet}\n",
                prog.location_of(*span)
            ));
            for py in embedded_python {
                format_py_expr(out, prog, py, indent + 2);
            }
        }
    }
}

fn format_py_expr(out: &mut String, prog: &ParsedProgram, expr: &PyExpr, indent: usize) {
    let pad = " ".repeat(indent);
    let loc = prog.location_of(expr.span());
    match expr {
        PyExpr::Ident { name, origin, .. } => {
            out.push_str(&format!("{pad}PyIdent({origin:?}) @ {loc}: {name}\n"));
        }
        PyExpr::Int { raw, .. } => {
            out.push_str(&format!("{pad}PyInt @ {loc}: {raw}\n"));
        }
        PyExpr::Float { raw, .. } => {
            out.push_str(&format!("{pad}PyFloat @ {loc}: {raw}\n"));
        }
        PyExpr::Bool { value, .. } => {
            out.push_str(&format!("{pad}PyBool @ {loc}: {value}\n"));
        }
        PyExpr::String { raw, .. } => {
            out.push_str(&format!("{pad}PyString @ {loc}: {raw}\n"));
        }
        PyExpr::NoneLit { .. } => {
            out.push_str(&format!("{pad}PyNone @ {loc}\n"));
        }
        PyExpr::RustExpr { source, .. } => {
            out.push_str(&format!("{pad}RustExpr @ {loc}: {source}\n"));
        }
        PyExpr::Dict(dict) => {
            out.push_str(&format!(
                "{pad}PyDict @ {loc} ({} entries)\n",
                dict.entries.len()
            ));
            for entry in &dict.entries {
                out.push_str(&format!("{pad}  Entry @ {}:\n", prog.location_of(entry.span)));
                format_py_expr(out, prog, &entry.key, indent + 4);
                format_py_expr(out, prog, &entry.value, indent + 4);
            }
        }
        PyExpr::List(list) => {
            out.push_str(&format!(
                "{pad}PyList @ {loc} ({} items)\n",
                list.elements.len()
            ));
            for elem in &list.elements {
                format_py_expr(out, prog, elem, indent + 2);
            }
        }
        PyExpr::Tuple { elements, .. } => {
            out.push_str(&format!(
                "{pad}PyTuple @ {loc} ({} items)\n",
                elements.len()
            ));
            for elem in elements {
                format_py_expr(out, prog, elem, indent + 2);
            }
        }
        PyExpr::Unary { op, operand, .. } => {
            out.push_str(&format!("{pad}PyUnary({op}) @ {loc}\n"));
            format_py_expr(out, prog, operand, indent + 2);
        }
        PyExpr::Binary {
            op, left, right, ..
        } => {
            out.push_str(&format!("{pad}PyBinary({op}) @ {loc}\n"));
            format_py_expr(out, prog, left, indent + 2);
            format_py_expr(out, prog, right, indent + 2);
        }
        PyExpr::ObjectExpr(obj) => {
            out.push_str(&format!(
                "{pad}PyObjectExpr({:?}) @ {loc}\n",
                obj.style
            ));
            format_py_expr(out, prog, &obj.base, indent + 2);
            for op in &obj.ops {
                match op {
                    PyAccessOp::Attr { name, span } => {
                        out.push_str(&format!(
                            "{pad}  .Attr @ {}: {name}\n",
                            prog.location_of(*span)
                        ));
                    }
                    PyAccessOp::Call { args, span } => {
                        out.push_str(&format!(
                            "{pad}  .Call @ {} ({} args)\n",
                            prog.location_of(*span),
                            args.len()
                        ));
                        format_call_args(out, prog, args, indent + 4);
                    }
                    PyAccessOp::MethodCall { name, args, span } => {
                        out.push_str(&format!(
                            "{pad}  .MethodCall @ {}: {name}({} args)\n",
                            prog.location_of(*span),
                            args.len()
                        ));
                        format_call_args(out, prog, args, indent + 4);
                    }
                    PyAccessOp::Index { key, span } => {
                        out.push_str(&format!(
                            "{pad}  .Index @ {}\n",
                            prog.location_of(*span)
                        ));
                        format_py_expr(out, prog, key, indent + 4);
                    }
                    PyAccessOp::Slice {
                        start,
                        stop,
                        step,
                        span,
                    } => {
                        out.push_str(&format!(
                            "{pad}  .Slice @ {}\n",
                            prog.location_of(*span)
                        ));
                        if let Some(s) = start {
                            out.push_str(&format!("{pad}    start:\n"));
                            format_py_expr(out, prog, s, indent + 6);
                        }
                        if let Some(e) = stop {
                            out.push_str(&format!("{pad}    stop:\n"));
                            format_py_expr(out, prog, e, indent + 6);
                        }
                        if let Some(st) = step {
                            out.push_str(&format!("{pad}    step:\n"));
                            format_py_expr(out, prog, st, indent + 6);
                        }
                    }
                    PyAccessOp::MultiIndex { items, span } => {
                        out.push_str(&format!(
                            "{pad}  .MultiIndex @ {} ({} axes)\n",
                            prog.location_of(*span),
                            items.len()
                        ));
                        for axis in items {
                            match axis {
                                PySubscriptItem::Index(e) => {
                                    format_py_expr(out, prog, e, indent + 4);
                                }
                                PySubscriptItem::Slice { start, stop, step } => {
                                    out.push_str(&format!("{pad}    AxisSlice:\n"));
                                    if let Some(s) = start {
                                        format_py_expr(out, prog, s, indent + 6);
                                    }
                                    if let Some(e) = stop {
                                        format_py_expr(out, prog, e, indent + 6);
                                    }
                                    if let Some(st) = step {
                                        format_py_expr(out, prog, st, indent + 6);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn format_call_args(out: &mut String, prog: &ParsedProgram, args: &[PyCallArg], indent: usize) {
    let pad = " ".repeat(indent);
    for arg in args {
        match arg {
            PyCallArg::Positional(expr) => format_py_expr(out, prog, expr, indent),
            PyCallArg::Keyword { name, value, span } => {
                out.push_str(&format!(
                    "{pad}KwArg @ {}: {name} =\n",
                    prog.location_of(*span)
                ));
                format_py_expr(out, prog, value, indent + 2);
            }
        }
    }
}

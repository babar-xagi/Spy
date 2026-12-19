use std::collections::HashMap;

use crate::ast::{
    BindingKind, BlockKind, FunctionAst, LetStmtAst, LineIndex, ParsedProgram, Phase4SyntaxNode,
    ProgramAst, PyAccessOp, PyCallArg, PyDictEntry, PyDictLiteral, PyExpr, PyExprStyle,
    PyIdentOrigin, PyListLiteral, PyObjectExpr, PySubscriptItem, PythonImport,
    PythonImportStatement, RustItemKind, Span, StmtAst, TopLevelItem,
};
use crate::lexer::{tokenize, Token, TokenKind};
use crate::ParseError;

/// Rust bridge methods exposed directly on `spy_runtime::LazyPyModule` (Phases 1–3).
const RUNTIME_BRIDGE_METHODS: &[&str] = &[
    "module",
    "bind",
    "bind_fn",
    "get",
    "attr",
    "call",
    "call0",
    "call_obj",
    "call_kw",
    "instantiate",
    "instantiate0",
    "name",
];

/// Rust bridge methods exposed directly on `spy_runtime::SpyObject` (Phases 3–6).
const SPY_OBJECT_BRIDGE_METHODS: &[&str] = &[
    "as_py",
    "into_callable",
    "is_none",
    "is_truthy",
    "as_bool",
    "as_i32",
    "as_i64",
    "as_u64",
    "as_usize",
    "as_f32",
    "as_f64",
    "as_string",
    "as_option",
    "to_vec",
    "to_bytes",
    "to_hashmap",
    "to_btreemap",
    "to_hashset",
    "to_btreeset",
    "to_tuple2",
    "to_tuple3",
    "iter_objects",
    "get_attr",
    "set_attr",
    "has_attr",
    "call_method",
    "call_method0",
    "method_kw",
    "call_obj",
    "call_kw",
    "get_item",
    "at",
    "at_as",
    "set_item",
    "del_item",
    "navigate",
    "eq_py",
    "type_name",
    "repr",
    "str_value",
    "clone",
];

/// Unambiguously Rust-only `SpyObject` methods that terminate a Python postfix chain
/// so users can write `df["B"].max().as_i64()?` or `arr[0:2].to_vec::<i64>()?`.
const SPY_OBJECT_CHAIN_BREAK_METHODS: &[&str] = &[
    "as_py",
    "into_callable",
    "is_none",
    "is_truthy",
    "as_bool",
    "as_i32",
    "as_i64",
    "as_u64",
    "as_usize",
    "as_f32",
    "as_f64",
    "as_string",
    "as_option",
    "to_vec",
    "to_bytes",
    "to_hashmap",
    "to_btreemap",
    "to_hashset",
    "to_btreeset",
    "to_tuple2",
    "to_tuple3",
    "iter_objects",
    "eq_py",
    "type_name",
    "repr",
    "str_value",
    "clone",
];

/// Parses a SPY `.rs` source file into zero-copy tokens, `use python::...` declarations,
/// and a full mixed Rust + Python Phase 4 AST.
pub fn parse_source(source: &str) -> Result<ParsedProgram, ParseError> {
    let (tokens, line_index) = tokenize(source)?;
    let mut parser = SpyParser::new(source, &tokens, &line_index);
    parser.parse_program()?;

    let SpyParser {
        python_imports,
        python_import_statements,
        rust_use_count,
        has_main_fn,
        main_body_open_brace,
        ast,
        ..
    } = parser;

    Ok(ParsedProgram {
        source: source.to_owned(),
        line_index,
        tokens,
        python_imports,
        python_import_statements,
        rust_use_count,
        has_main_fn,
        main_body_open_brace,
        ast,
    })
}

struct ScopeStack {
    frames: Vec<HashMap<String, BindingKind>>,
}

impl ScopeStack {
    fn new() -> Self {
        Self {
            frames: vec![HashMap::new()],
        }
    }

    fn push(&mut self) {
        self.frames.push(HashMap::new());
    }

    fn pop(&mut self) {
        if self.frames.len() > 1 {
            self.frames.pop();
        }
    }

    fn insert(&mut self, name: String, kind: BindingKind) {
        if let Some(top) = self.frames.last_mut() {
            top.insert(name, kind);
        }
    }

    fn lookup(&self, name: &str) -> Option<BindingKind> {
        for frame in self.frames.iter().rev() {
            if let Some(&kind) = frame.get(name) {
                return Some(kind);
            }
        }
        None
    }
}

struct SpyParser<'a> {
    source: &'a str,
    tokens: &'a [Token],
    line_index: &'a LineIndex,
    pos: usize,
    scopes: ScopeStack,
    python_imports: Vec<PythonImport>,
    python_import_statements: Vec<PythonImportStatement>,
    rust_use_count: usize,
    has_main_fn: bool,
    main_body_open_brace: Option<usize>,
    ast: ProgramAst,
}

impl<'a> SpyParser<'a> {
    fn new(source: &'a str, tokens: &'a [Token], line_index: &'a LineIndex) -> Self {
        Self {
            source,
            tokens,
            line_index,
            pos: 0,
            scopes: ScopeStack::new(),
            python_imports: Vec::new(),
            python_import_statements: Vec::new(),
            rust_use_count: 0,
            has_main_fn: false,
            main_body_open_brace: None,
            ast: ProgramAst::default(),
        }
    }

    fn peek(&self) -> Option<Token> {
        self.tokens.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<Token> {
        self.tokens.get(self.pos + offset).copied()
    }

    fn lexeme(&self, tok: Token) -> &'a str {
        tok.lexeme(self.source)
    }

    fn syntax_err(&self, offset: usize, message: impl Into<String>) -> ParseError {
        ParseError::SyntaxError {
            location: self.line_index.location(offset),
            message: message.into(),
        }
    }

    fn eof_offset(&self) -> usize {
        self.tokens
            .last()
            .map(|t| t.span.end)
            .unwrap_or(self.source.len())
    }

    fn parse_program(&mut self) -> Result<(), ParseError> {
        while self.pos < self.tokens.len() {
            self.skip_attributes();
            if self.pos >= self.tokens.len() {
                break;
            }
            if let Some(item) = self.parse_top_level_item()? {
                self.ast.items.push(item);
            }
        }
        Ok(())
    }

    fn skip_attributes(&mut self) {
        while let Some(tok) = self.peek() {
            if tok.kind == TokenKind::Pound {
                self.pos += 1;
                if self.peek().map(|t| t.kind) == Some(TokenKind::Bang) {
                    self.pos += 1;
                }
                if self.peek().map(|t| t.kind) == Some(TokenKind::LBracket) {
                    self.skip_balanced(TokenKind::LBracket, TokenKind::RBracket);
                }
            } else {
                break;
            }
        }
    }

    fn parse_top_level_item(&mut self) -> Result<Option<TopLevelItem>, ParseError> {
        let item_start = self.peek().unwrap().span.start;
        let mut is_pub = false;

        if self.peek().map(|t| t.kind) == Some(TokenKind::KwPub) {
            is_pub = true;
            self.pos += 1;
            if self.peek().map(|t| t.kind) == Some(TokenKind::LParen) {
                self.skip_balanced(TokenKind::LParen, TokenKind::RParen);
            }
        }

        // Handle `use` (either `use python::...;` or standard Rust `use ...;`)
        if self.peek().map(|t| t.kind) == Some(TokenKind::KwUse) {
            if let Some((stmt, next_idx)) =
                try_parse_python_use(self.source, self.tokens, self.pos, self.line_index)?
            {
                for imp in &stmt.imports {
                    self.scopes
                        .insert(imp.alias.clone(), BindingKind::PythonModule);
                }
                self.python_imports.extend(stmt.imports.clone());
                self.python_import_statements.push(stmt.clone());
                self.pos = next_idx;
                return Ok(Some(TopLevelItem::PythonImport(stmt)));
            } else {
                self.rust_use_count += 1;
                let use_end = self.skip_until_semi();
                let path = self.source[item_start..use_end].trim().to_owned();
                return Ok(Some(TopLevelItem::RustUse {
                    path,
                    span: Span::new(item_start, use_end),
                }));
            }
        }

        // Optional function qualifiers (`async`, `unsafe`, `const` before `fn`)
        let saved = self.pos;
        while let Some(tok) = self.peek() {
            match tok.kind {
                TokenKind::KwAsync | TokenKind::KwUnsafe => self.pos += 1,
                TokenKind::KwConst
                    if matches!(
                        self.peek_at(1).map(|t| t.kind),
                        Some(TokenKind::KwFn | TokenKind::KwUnsafe)
                    ) =>
                {
                    self.pos += 1;
                }
                _ => break,
            }
        }

        if self.peek().map(|t| t.kind) == Some(TokenKind::KwFn) {
            let func = self.parse_function(item_start, is_pub)?;
            return Ok(Some(TopLevelItem::Function(func)));
        }

        // Restore if modifiers belonged to `unsafe impl`/`unsafe trait`/`const FOO`
        self.pos = saved;

        let Some(tok) = self.peek() else {
            return Ok(None);
        };

        let rust_kind = match tok.kind {
            TokenKind::KwStruct => Some(RustItemKind::Struct),
            TokenKind::KwEnum => Some(RustItemKind::Enum),
            TokenKind::KwImpl => Some(RustItemKind::Impl),
            TokenKind::KwTrait => Some(RustItemKind::Trait),
            TokenKind::KwMod => Some(RustItemKind::Mod),
            TokenKind::KwConst => Some(RustItemKind::Const),
            TokenKind::KwStatic => Some(RustItemKind::Static),
            TokenKind::KwType => Some(RustItemKind::TypeAlias),
            TokenKind::KwUnsafe => {
                self.pos += 1;
                match self.peek().map(|t| t.kind) {
                    Some(TokenKind::KwImpl) => Some(RustItemKind::Impl),
                    Some(TokenKind::KwTrait) => Some(RustItemKind::Trait),
                    _ => None,
                }
            }
            _ => None,
        };

        if let Some(kind) = rust_kind {
            self.pos += 1;
            let name = self.peek().and_then(|t| {
                if t.kind == TokenKind::Ident {
                    Some(self.lexeme(t).to_owned())
                } else {
                    None
                }
            });
            let end = self.skip_rust_item_body();
            return Ok(Some(TopLevelItem::RustItem {
                kind,
                name,
                span: Span::new(item_start, end),
            }));
        }

        // Top-level macro invocation (e.g. `macro_rules!`, `lazy_static!`)
        if tok.kind == TokenKind::Ident && self.peek_at(1).map(|t| t.kind) == Some(TokenKind::Bang)
        {
            let name = self.lexeme(tok).to_owned();
            self.pos += 2;
            let end = self.skip_macro_tail(tok.span.end);
            return Ok(Some(TopLevelItem::RustItem {
                kind: RustItemKind::MacroInvocation,
                name: Some(name),
                span: Span::new(item_start, end),
            }));
        }

        // Fallback: advance past unknown top-level token cleanly
        self.pos += 1;
        Ok(None)
    }

    fn parse_function(&mut self, item_start: usize, is_pub: bool) -> Result<FunctionAst, ParseError> {
        let fn_tok = self.peek().unwrap();
        self.pos += 1; // consume `fn`

        let Some(name_tok) = self.peek() else {
            return Err(self.syntax_err(fn_tok.span.end, "expected function name after `fn`"));
        };
        if name_tok.kind != TokenKind::Ident {
            return Err(self.syntax_err(
                name_tok.span.start,
                format!(
                    "expected function name after `fn`, found `{}`",
                    self.lexeme(name_tok)
                ),
            ));
        }
        let name = self.lexeme(name_tok).to_owned();
        self.pos += 1;

        // Skip optional generic parameters `<...>`
        if self.peek().map(|t| t.kind) == Some(TokenKind::Lt) {
            self.skip_angle_brackets();
        }

        let Some(lparen) = self.peek().filter(|t| t.kind == TokenKind::LParen) else {
            let off = self
                .peek()
                .map(|t| t.span.start)
                .unwrap_or(name_tok.span.end);
            return Err(self.syntax_err(off, format!("expected `(` after `fn {name}`")));
        };
        let params_start = lparen.span.start;
        let params = self.collect_fn_params();
        let params_end = self.tokens[self.pos.saturating_sub(1)].span.end;

        // Capture optional `-> ReturnType` before `{` / `where` / `;`
        let mut return_type = None;
        if self.peek().map(|t| t.kind) == Some(TokenKind::Arrow) {
            self.pos += 1;
            let ret_start = self.peek().map(|t| t.span.start).unwrap_or(params_end);
            let mut ret_end = ret_start;
            while let Some(tok) = self.peek() {
                if matches!(
                    tok.kind,
                    TokenKind::LBrace | TokenKind::KwWhere | TokenKind::Semi
                ) {
                    break;
                }
                self.advance_balanced_one();
                ret_end = self.tokens[self.pos.saturating_sub(1)].span.end;
            }
            if ret_end > ret_start {
                return_type = Some(self.source[ret_start..ret_end].trim().to_owned());
            }
        }

        // Advance to function body `{` (or `;` for trait/extern declarations)
        while let Some(tok) = self.peek() {
            match tok.kind {
                TokenKind::LBrace => break,
                TokenKind::Semi => {
                    let end = tok.span.end;
                    self.pos += 1;
                    return Ok(FunctionAst {
                        name,
                        is_pub,
                        params_span: Span::new(params_start, params_end),
                        return_type,
                        body_span: Span::new(end, end),
                        body_open_brace: end,
                        statements: Vec::new(),
                        span: Span::new(item_start, end),
                    });
                }
                _ => self.pos += 1,
            }
        }

        let Some(open_brace) = self.peek().filter(|t| t.kind == TokenKind::LBrace) else {
            return Err(self.syntax_err(
                self.eof_offset(),
                format!("expected `{{` to start body of `fn {name}`"),
            ));
        };

        if name == "main" {
            self.has_main_fn = true;
            if self.main_body_open_brace.is_none() {
                self.main_body_open_brace = Some(open_brace.span.end);
            }
        }

        self.scopes.push();
        for (param, kind) in params {
            self.scopes.insert(param, kind);
        }
        let (statements, body_span) = self.parse_block_body()?;
        self.scopes.pop();

        Ok(FunctionAst {
            name,
            is_pub,
            params_span: Span::new(params_start, params_end),
            return_type,
            body_span,
            body_open_brace: open_brace.span.end,
            statements,
            span: Span::new(item_start, body_span.end),
        })
    }

    fn collect_fn_params(&mut self) -> Vec<(String, BindingKind)> {
        let mut params = Vec::new();
        if self.peek().map(|t| t.kind) != Some(TokenKind::LParen) {
            return params;
        }
        self.pos += 1;
        let mut depth = 1usize;
        let mut expect_param = true;
        let mut current_name: Option<String> = None;
        let mut current_is_spy_obj = false;
        while let Some(tok) = self.peek() {
            match tok.kind {
                TokenKind::LParen => {
                    depth += 1;
                    self.pos += 1;
                }
                TokenKind::RParen => {
                    depth -= 1;
                    self.pos += 1;
                    if depth == 0 {
                        if let Some(name) = current_name.take() {
                            let kind = if current_is_spy_obj {
                                BindingKind::PythonObject
                            } else {
                                BindingKind::Rust
                            };
                            params.push((name, kind));
                        }
                        break;
                    }
                }
                TokenKind::Comma if depth == 1 => {
                    if let Some(name) = current_name.take() {
                        let kind = if current_is_spy_obj {
                            BindingKind::PythonObject
                        } else {
                            BindingKind::Rust
                        };
                        params.push((name, kind));
                    }
                    current_is_spy_obj = false;
                    expect_param = true;
                    self.pos += 1;
                }
                TokenKind::KwMut if depth == 1 && expect_param => {
                    self.pos += 1;
                }
                TokenKind::Ident if depth == 1 && expect_param => {
                    let word = self.lexeme(tok);
                    if word != "self" {
                        current_name = Some(word.to_owned());
                    }
                    expect_param = false;
                    self.pos += 1;
                }
                TokenKind::Ident if !expect_param => {
                    if self.lexeme(tok) == "SpyObject" {
                        current_is_spy_obj = true;
                    }
                    self.pos += 1;
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
        params
    }

    fn parse_block_body(&mut self) -> Result<(Vec<StmtAst>, Span), ParseError> {
        let open = self.peek().unwrap();
        debug_assert_eq!(open.kind, TokenKind::LBrace);
        let block_start = open.span.start;
        self.pos += 1;

        let mut stmts = Vec::new();
        while let Some(tok) = self.peek() {
            if tok.kind == TokenKind::RBrace {
                let block_end = tok.span.end;
                self.pos += 1;
                return Ok((stmts, Span::new(block_start, block_end)));
            }
            if tok.kind == TokenKind::Semi {
                self.pos += 1;
                continue;
            }
            let stmt = self.parse_statement()?;
            stmts.push(stmt);
        }

        Err(self.syntax_err(block_start, "unclosed `{` block"))
    }

    fn parse_statement(&mut self) -> Result<StmtAst, ParseError> {
        self.skip_attributes();
        let tok = self.peek().unwrap();

        // Local `use python::...;`
        if tok.kind == TokenKind::KwUse {
            if let Some((stmt, next_idx)) =
                try_parse_python_use(self.source, self.tokens, self.pos, self.line_index)?
            {
                for imp in &stmt.imports {
                    self.scopes
                        .insert(imp.alias.clone(), BindingKind::PythonModule);
                }
                self.python_imports.extend(stmt.imports.clone());
                self.python_import_statements.push(stmt.clone());
                self.pos = next_idx;
                return Ok(StmtAst::PythonImport(stmt));
            }
            self.rust_use_count += 1;
            let end = self.skip_until_semi();
            return Ok(StmtAst::RustStmt {
                span: Span::new(tok.span.start, end),
                embedded_python: Vec::new(),
            });
        }

        // `let [mut] <name> [: <ty>] = <expr>;`
        if tok.kind == TokenKind::KwLet {
            return self.parse_let_statement();
        }

        // `return [<expr>];`
        if tok.kind == TokenKind::KwReturn {
            return self.parse_return_statement();
        }

        // Nested control-flow blocks (`if`, `else`, `for`, `while`, `loop`, `match`, `{ ... }`)
        if matches!(
            tok.kind,
            TokenKind::KwIf
                | TokenKind::KwElse
                | TokenKind::KwFor
                | TokenKind::KwWhile
                | TokenKind::KwLoop
                | TokenKind::KwMatch
        ) {
            return self.parse_control_block();
        }

        if tok.kind == TokenKind::LBrace {
            if self.looks_like_py_dict_literal(self.pos) {
                let dict = self.parse_py_dict()?;
                let expr = PyExpr::Dict(dict);
                let has_semi = self.consume_optional_semi();
                let span = expr.span();
                self.record_python_expr(&expr);
                return Ok(StmtAst::PythonExpr {
                    expr,
                    has_semi,
                    span,
                });
            }
            self.scopes.push();
            let (statements, span) = self.parse_block_body()?;
            self.scopes.pop();
            return Ok(StmtAst::Block {
                kind: BlockKind::Plain,
                span,
                header_python: Vec::new(),
                statements,
            });
        }

        // Macro call `ident!(...)` / `ident![...]` / `ident!{...}`
        if tok.kind == TokenKind::Ident && self.peek_at(1).map(|t| t.kind) == Some(TokenKind::Bang)
        {
            return self.parse_macro_call_stmt();
        }

        // Standalone Python expression statement (`pd.show();`, `df["B"].max()`)
        // or Python item/attribute assignment (`d["c"] = [7, 8, 9];`, `obj.x = 42;`).
        if self.starts_python_expr(self.pos) {
            let expr = self.parse_python_root_expr()?;

            if let PyExpr::ObjectExpr(ref target) = expr
                && target.style == PyExprStyle::PythonSyntax
                && matches!(
                    target.ops.last(),
                    Some(
                        PyAccessOp::Index { .. }
                            | PyAccessOp::MultiIndex { .. }
                            | PyAccessOp::Attr { .. }
                    )
                )
                && self.peek().map(|t| t.kind) == Some(TokenKind::Eq)
            {
                let target_obj = target.clone();
                self.pos += 1; // consume `=`
                let value = self.parse_py_value_expr(&[TokenKind::Semi, TokenKind::RBrace])?;
                let mut end = value.span().end;
                if self.peek().map(|t| t.kind) == Some(TokenKind::Question) {
                    end = self.peek().unwrap().span.end;
                    self.pos += 1;
                }
                let has_semi = self.consume_optional_semi();
                if has_semi {
                    end = self.tokens[self.pos - 1].span.end;
                }
                let assign_span = Span::new(tok.span.start, end);
                collect_dicts_and_lists(
                    &expr,
                    &mut self.ast.python_dicts,
                    &mut self.ast.python_lists,
                );
                collect_dicts_and_lists(
                    &value,
                    &mut self.ast.python_dicts,
                    &mut self.ast.python_lists,
                );
                let snippet = self.source[assign_span.start..assign_span.end]
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                self.ast.phase4_syntax_nodes.push(Phase4SyntaxNode {
                    kind: "Python assignment",
                    snippet,
                    span: assign_span,
                });
                return Ok(StmtAst::PythonAssign {
                    target: target_obj,
                    value,
                    has_semi,
                    span: assign_span,
                });
            }

            if self.peek().map(|t| t.kind) == Some(TokenKind::Question) {
                self.pos += 1;
            }
            if !matches!(
                self.peek().map(|t| t.kind),
                Some(TokenKind::Semi | TokenKind::RBrace) | None
            ) {
                self.record_python_expr(&expr);
                let (mut trailing, end) = self.scan_rust_stmt_for_python()?;
                let mut embedded = Vec::with_capacity(1 + trailing.len());
                embedded.push(expr);
                embedded.append(&mut trailing);
                return Ok(StmtAst::RustStmt {
                    span: Span::new(tok.span.start, end),
                    embedded_python: embedded,
                });
            }
            let end_before_semi = expr.span().end;
            let has_semi = self.consume_optional_semi();
            let end = if has_semi {
                self.tokens[self.pos - 1].span.end
            } else {
                end_before_semi
            };
            self.record_python_expr(&expr);
            return Ok(StmtAst::PythonExpr {
                expr,
                has_semi,
                span: Span::new(tok.span.start, end),
            });
        }

        // Generic Rust statement (also scans for embedded Python expressions like `x = math.sqrt(9.0).as_f64()?;`)
        let (embedded_python, end) = self.scan_rust_stmt_for_python()?;
        Ok(StmtAst::RustStmt {
            span: Span::new(tok.span.start, end),
            embedded_python,
        })
    }

    fn parse_let_statement(&mut self) -> Result<StmtAst, ParseError> {
        let start = self.peek().unwrap().span.start;
        self.pos += 1; // consume `let`

        let mut mutable = false;
        if self.peek().map(|t| t.kind) == Some(TokenKind::KwMut) {
            mutable = true;
            self.pos += 1;
        }

        let name = if let Some(tok) = self.peek() {
            if tok.kind == TokenKind::Ident {
                self.pos += 1;
                self.lexeme(tok).to_owned()
            } else {
                // Destructuring pattern like `let (a, b) = ...;` or `let Some(x) = ...;`
                let pat_start = tok.span.start;
                while let Some(t) = self.peek() {
                    if matches!(t.kind, TokenKind::Eq | TokenKind::Colon | TokenKind::Semi) {
                        break;
                    }
                    self.advance_balanced_one();
                }
                let pat_end = self
                    .tokens
                    .get(self.pos.saturating_sub(1))
                    .map(|t| t.span.end)
                    .unwrap_or(pat_start);
                self.source[pat_start..pat_end].trim().to_owned()
            }
        } else {
            return Err(self.syntax_err(start, "expected binding name after `let`"));
        };

        // Optional `: Type`
        let mut type_annotation = None;
        if self.peek().map(|t| t.kind) == Some(TokenKind::Colon) {
            self.pos += 1;
            let ty_start = self.peek().map(|t| t.span.start).unwrap_or(start);
            while let Some(t) = self.peek() {
                if matches!(t.kind, TokenKind::Eq | TokenKind::Semi) {
                    break;
                }
                self.advance_balanced_one();
            }
            let ty_end = self
                .tokens
                .get(self.pos.saturating_sub(1))
                .map(|t| t.span.end)
                .unwrap_or(ty_start);
            type_annotation = Some(self.source[ty_start..ty_end].trim().to_owned());
        }

        if self.peek().map(|t| t.kind) != Some(TokenKind::Eq) {
            let end = self.skip_until_semi();
            if is_simple_ident(&name) {
                self.scopes.insert(name.clone(), BindingKind::Rust);
            }
            return Ok(StmtAst::Let(LetStmtAst {
                name,
                mutable,
                type_annotation,
                binding_kind: BindingKind::Rust,
                init_python: None,
                embedded_python: Vec::new(),
                init_span: None,
                span: Span::new(start, end),
            }));
        }
        self.pos += 1; // consume `=`

        let rhs_start = self.peek().map(|t| t.span.start).unwrap_or(start);
        if self.starts_python_expr(self.pos) {
            let py_expr = self.parse_python_root_expr()?;
            if self.peek().map(|t| t.kind) == Some(TokenKind::Question) {
                self.pos += 1;
            }
            // If trailing Rust tokens exist before `;` (e.g., `.as_i64()? + 1`), consume & scan them.
            let mut end = py_expr.span().end;
            let mut has_trailing_rust = false;
            let mut embedded_python = Vec::new();
            while let Some(t) = self.peek() {
                if t.kind == TokenKind::Semi {
                    end = t.span.end;
                    self.pos += 1;
                    break;
                }
                if t.kind == TokenKind::RBrace {
                    break;
                }
                has_trailing_rust = true;
                if self.starts_python_expr(self.pos) {
                    let inner = self.parse_python_root_expr()?;
                    end = inner.span().end;
                    self.record_python_expr(&inner);
                    embedded_python.push(inner);
                } else {
                    self.advance_balanced_one();
                    end = self.tokens[self.pos.saturating_sub(1)].span.end;
                }
            }

            let is_py_syntax = py_expr.uses_phase4_syntax();
            let extracts_to_rust = type_annotation
                .as_deref()
                .is_some_and(|ty| !is_spy_object_type_annotation(ty));
            let binding_kind = if is_py_syntax && !has_trailing_rust && !extracts_to_rust {
                BindingKind::PythonObject
            } else {
                BindingKind::Rust
            };
            self.register_let_pattern_bindings(&name, binding_kind);
            self.record_python_expr(&py_expr);

            return Ok(StmtAst::Let(LetStmtAst {
                name,
                mutable,
                type_annotation,
                binding_kind,
                init_span: Some(py_expr.span()),
                init_python: Some(py_expr),
                embedded_python,
                span: Span::new(start, end),
            }));
        }

        // Check bare `PythonObject` variable initializer:
        // - `let max_i64: i64 = maximum;` or `let (k, v): (String, i64) = pair;` -> typed extraction
        // - `let (k, v) = pair;` -> tuple unpack into `(SpyObject, SpyObject)`
        // - `let alias = df;` -> plain alias propagating `BindingKind::PythonObject`
        let bare_py_var_tok = self.peek().filter(|t| {
            t.kind == TokenKind::Ident
                && self.scopes.lookup(self.lexeme(*t)) == Some(BindingKind::PythonObject)
                && matches!(
                    self.peek_at(1).map(|n| n.kind),
                    Some(TokenKind::Semi)
                        | Some(TokenKind::Question)
                            if self.peek_at(1).map(|n| n.kind) == Some(TokenKind::Semi)
                                || self.peek_at(2).map(|n| n.kind) == Some(TokenKind::Semi)
                )
        });
        let extracts_to_rust = type_annotation
            .as_deref()
            .is_some_and(|ty| !is_spy_object_type_annotation(ty));
        let is_tuple_pat = extract_tuple_pattern_idents(&name).is_some();

        if let Some(var_tok) = bare_py_var_tok
            && (extracts_to_rust || (type_annotation.is_none() && is_tuple_pat))
        {
            let var_name = self.lexeme(var_tok).to_owned();
            let ident_expr = PyExpr::Ident {
                name: var_name,
                origin: PyIdentOrigin::PythonVariable,
                span: var_tok.span,
            };
            self.pos += 1; // consume ident
            if self.peek().map(|t| t.kind) == Some(TokenKind::Question) {
                self.pos += 1;
            }
            let end = if self.peek().map(|t| t.kind) == Some(TokenKind::Semi) {
                let s = self.peek().unwrap().span.end;
                self.pos += 1;
                s
            } else {
                var_tok.span.end
            };

            let binding_kind = if extracts_to_rust {
                BindingKind::Rust
            } else {
                BindingKind::PythonObject
            };
            self.register_let_pattern_bindings(&name, binding_kind);
            self.ast.python_exprs.push(ident_expr.clone());
            self.ast.phase4_syntax_nodes.push(Phase4SyntaxNode {
                kind: "Python value conversion",
                snippet: self.lexeme(var_tok).to_owned(),
                span: var_tok.span,
            });

            return Ok(StmtAst::Let(LetStmtAst {
                name,
                mutable,
                type_annotation,
                binding_kind,
                init_span: Some(var_tok.span),
                init_python: Some(ident_expr),
                embedded_python: Vec::new(),
                span: Span::new(start, end),
            }));
        }

        // Check simple re-binding of an existing `PythonObject` (`let alias = df;`)
        let rhs_is_py_alias = bare_py_var_tok.is_some();

        // Standard Rust initializer expression (also scans for embedded Python expressions)
        let (embedded_python, end) = self.scan_rust_stmt_for_python()?;
        let binding_kind = if rhs_is_py_alias && !extracts_to_rust {
            BindingKind::PythonObject
        } else {
            BindingKind::Rust
        };
        self.register_let_pattern_bindings(&name, binding_kind);
        Ok(StmtAst::Let(LetStmtAst {
            name,
            mutable,
            type_annotation,
            binding_kind,
            init_python: None,
            embedded_python,
            init_span: Some(Span::new(rhs_start, end.saturating_sub(1).max(rhs_start))),
            span: Span::new(start, end),
        }))
    }

    fn parse_return_statement(&mut self) -> Result<StmtAst, ParseError> {
        let start = self.peek().unwrap().span.start;
        self.pos += 1; // consume `return`
        if self.peek().map(|t| t.kind) == Some(TokenKind::Semi) {
            let end = self.peek().unwrap().span.end;
            self.pos += 1;
            return Ok(StmtAst::Return {
                python_expr: None,
                embedded_python: Vec::new(),
                span: Span::new(start, end),
            });
        }
        if self.starts_python_expr(self.pos) {
            let expr = self.parse_python_root_expr()?;
            if self.peek().map(|t| t.kind) == Some(TokenKind::Question) {
                self.pos += 1;
            }
            if !matches!(
                self.peek().map(|t| t.kind),
                Some(TokenKind::Semi | TokenKind::RBrace) | None
            ) {
                self.record_python_expr(&expr);
                let (mut trailing, end) = self.scan_rust_stmt_for_python()?;
                let mut embedded = Vec::with_capacity(1 + trailing.len());
                embedded.push(expr);
                embedded.append(&mut trailing);
                return Ok(StmtAst::Return {
                    python_expr: None,
                    embedded_python: embedded,
                    span: Span::new(start, end),
                });
            }
            let has_semi = self.consume_optional_semi();
            let end = if has_semi {
                self.tokens[self.pos - 1].span.end
            } else {
                expr.span().end
            };
            self.record_python_expr(&expr);
            return Ok(StmtAst::Return {
                python_expr: Some(expr),
                embedded_python: Vec::new(),
                span: Span::new(start, end),
            });
        }
        let (embedded_python, end) = self.scan_rust_stmt_for_python()?;
        Ok(StmtAst::Return {
            python_expr: None,
            embedded_python,
            span: Span::new(start, end),
        })
    }

    fn parse_control_block(&mut self) -> Result<StmtAst, ParseError> {
        let tok = self.peek().unwrap();
        let start = tok.span.start;
        let kind = match tok.kind {
            TokenKind::KwIf => BlockKind::If,
            TokenKind::KwElse => BlockKind::Else,
            TokenKind::KwFor => BlockKind::For,
            TokenKind::KwWhile => BlockKind::While,
            TokenKind::KwLoop => BlockKind::Loop,
            TokenKind::KwMatch => BlockKind::Match,
            _ => BlockKind::Plain,
        };
        self.pos += 1;

        // `else if ...` chains cleanly as nested statement
        if kind == BlockKind::Else && self.peek().map(|t| t.kind) == Some(TokenKind::KwIf) {
            let inner = self.parse_control_block()?;
            let end = match &inner {
                StmtAst::Block { span, .. } => span.end,
                _ => start,
            };
            return Ok(StmtAst::Block {
                kind: BlockKind::Else,
                span: Span::new(start, end),
                header_python: Vec::new(),
                statements: vec![inner],
            });
        }

        // Capture loop variable for `for <var> in ...` so it shadows outer Python aliases
        // or inherits `PythonObject` when iterating over a Python iterable.
        let mut loop_binding = None;
        if kind == BlockKind::For
            && let Some(var_tok) = self.peek()
            && var_tok.kind == TokenKind::Ident
        {
            loop_binding = Some(self.lexeme(var_tok).to_owned());
        }

        // Scan header up to opening `{`, recording any embedded Python expressions
        let mut header_python = Vec::new();
        let mut seen_for_in = false;
        let mut for_iterates_py_var = false;
        while let Some(t) = self.peek() {
            if t.kind == TokenKind::LBrace && !self.looks_like_py_dict_literal(self.pos) {
                break;
            }
            if t.kind == TokenKind::Semi {
                let end = t.span.end;
                self.pos += 1;
                return Ok(StmtAst::RustStmt {
                    span: Span::new(start, end),
                    embedded_python: header_python,
                });
            }
            if kind == BlockKind::For && t.kind == TokenKind::KwIn {
                seen_for_in = true;
                self.pos += 1;
                // Check `for item in py_obj {` or `for item in &py_obj {`
                let iter_idx = if self.peek().map(|n| n.kind) == Some(TokenKind::And) {
                    self.pos + 1
                } else {
                    self.pos
                };
                if let Some(iter_tok) = self.tokens.get(iter_idx)
                    && iter_tok.kind == TokenKind::Ident
                    && self.scopes.lookup(self.lexeme(*iter_tok)) == Some(BindingKind::PythonObject)
                    && self.tokens.get(iter_idx + 1).map(|n| n.kind) == Some(TokenKind::LBrace)
                {
                    for_iterates_py_var = true;
                }
                continue;
            }
            if self.starts_python_expr(self.pos) {
                let expr = self.parse_python_root_expr()?;
                self.record_python_expr(&expr);
                header_python.push(expr);
                continue;
            }
            if matches!(t.kind, TokenKind::LParen | TokenKind::LBracket) {
                self.pos += 1;
                continue;
            }
            self.advance_balanced_one();
        }

        if self.peek().map(|t| t.kind) != Some(TokenKind::LBrace) {
            return Err(self.syntax_err(
                self.eof_offset(),
                format!("expected `{{` after `{}`", kind.label()),
            ));
        }

        if kind == BlockKind::Match {
            let block_end = self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
            return Ok(StmtAst::Block {
                kind,
                span: Span::new(start, block_end),
                header_python,
                statements: Vec::new(),
            });
        }

        let for_iterates_python = kind == BlockKind::For
            && seen_for_in
            && (for_iterates_py_var || header_python.iter().any(PyExpr::uses_phase4_syntax));

        self.scopes.push();
        if let Some(var) = loop_binding {
            let bind_kind = if for_iterates_python {
                BindingKind::PythonObject
            } else {
                BindingKind::Rust
            };
            self.scopes.insert(var, bind_kind);
        }
        let (statements, body_span) = self.parse_block_body()?;
        self.scopes.pop();

        Ok(StmtAst::Block {
            kind,
            span: Span::new(start, body_span.end),
            header_python,
            statements,
        })
    }

    fn parse_macro_call_stmt(&mut self) -> Result<StmtAst, ParseError> {
        let name_tok = self.peek().unwrap();
        let name = self.lexeme(name_tok).to_owned();
        let start = name_tok.span.start;
        self.pos += 2; // consume `ident` and `!`

        let mut embedded_python = Vec::new();
        let Some(open) = self.peek() else {
            return Ok(StmtAst::MacroCall {
                name,
                span: Span::new(start, name_tok.span.end),
                embedded_python,
            });
        };

        let close_kind = match open.kind {
            TokenKind::LParen => TokenKind::RParen,
            TokenKind::LBracket => TokenKind::RBracket,
            TokenKind::LBrace => TokenKind::RBrace,
            _ => {
                let end = self.skip_rust_statement();
                return Ok(StmtAst::MacroCall {
                    name,
                    span: Span::new(start, end),
                    embedded_python,
                });
            }
        };

        // Scan inside macro argument list for embedded Python-style expressions
        // (e.g., `println!("max={}", df["B"].max())`) while leaving macros like
        // `py_dict! { "a" => 1 }` untouched as native Rust macro syntax.
        let scan_embedded = open.kind == TokenKind::LParen && name != "py_dict" && name != "py_list";
        if scan_embedded {
            self.pos += 1;
            let mut depth = 1usize;
            while let Some(tok) = self.peek() {
                if tok.kind == open.kind {
                    depth += 1;
                    self.pos += 1;
                    continue;
                }
                if tok.kind == close_kind {
                    depth -= 1;
                    self.pos += 1;
                    if depth == 0 {
                        break;
                    }
                    continue;
                }
                if tok.kind == TokenKind::Ident
                    && self.peek_at(1).map(|t| t.kind) == Some(TokenKind::Bang)
                    && matches!(self.lexeme(tok), "py_dict" | "py_list")
                {
                    self.pos += 2;
                    let _ = self.skip_macro_tail(tok.span.end);
                    continue;
                }
                if self.starts_python_expr(self.pos) {
                    let expr = self.parse_python_root_expr()?;
                    self.record_python_expr(&expr);
                    embedded_python.push(expr);
                    continue;
                }
                self.pos += 1;
            }
        } else {
            let _ = self.skip_balanced(open.kind, close_kind);
        }

        let _ = self.consume_optional_semi();
        let end = self.tokens[self.pos.saturating_sub(1)].span.end;

        Ok(StmtAst::MacroCall {
            name,
            span: Span::new(start, end),
            embedded_python,
        })
    }

    /// Returns `true` when position `idx` begins a Python dictionary literal, a
    /// Python module/object expression (`pd.DataFrame(...)`, `df["B"].max()`, `df.shape`),
    /// a Python binary/unary operation (`arr * 2`, `~mask`, `(df["A"] >= 2) & (df["B"] <= 6)`).
    fn starts_python_expr(&self, idx: usize) -> bool {
        let Some(tok) = self.tokens.get(idx) else {
            return false;
        };
        if tok.kind == TokenKind::LBrace {
            return self.looks_like_py_dict_literal(idx);
        }
        if matches!(tok.kind, TokenKind::Tilde | TokenKind::Minus) {
            if let Some(next) = self.tokens.get(idx + 1) {
                if next.kind == TokenKind::Ident
                    && self.scopes.lookup(self.lexeme(*next)) == Some(BindingKind::PythonObject)
                {
                    return true;
                }
                return self.starts_python_expr(idx + 1);
            }
            return false;
        }
        if tok.kind == TokenKind::LParen {
            return self.paren_starts_python_expr(idx);
        }
        if tok.kind == TokenKind::Ident {
            let name = self.lexeme(*tok);
            let Some(kind) = self.scopes.lookup(name) else {
                return false;
            };
            if !matches!(kind, BindingKind::PythonModule | BindingKind::PythonObject) {
                return false;
            }
            let Some(next) = self.tokens.get(idx + 1) else {
                return false;
            };
            // Module/object postfix access (`.`, `[`, `(`) OR binary op on a `PythonObject` (`arr * 2`, `arr > 10`)
            if matches!(
                next.kind,
                TokenKind::Dot | TokenKind::LBracket | TokenKind::LParen
            ) {
                return true;
            }
            if kind == BindingKind::PythonObject && py_binop_precedence(next.kind).is_some() {
                return true;
            }
        }
        false
    }

    fn paren_starts_python_expr(&self, lparen_idx: usize) -> bool {
        if self.tokens.get(lparen_idx).map(|t| t.kind) != Some(TokenKind::LParen) {
            return false;
        }
        if !self.starts_python_expr(lparen_idx + 1) {
            return false;
        }
        // Walk to matching `)`; reject Rust tuples (containing top-level `,`) and require
        // a Python binary operator or postfix op (`.`, `[`, `(`) immediately after `)`.
        let mut depth = 0usize;
        let mut i = lparen_idx;
        while let Some(tok) = self.tokens.get(i) {
            match tok.kind {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let after = self.tokens.get(i + 1).map(|t| t.kind);
                        return after.is_some_and(|k| {
                            py_binop_precedence(k).is_some()
                                || matches!(k, TokenKind::Dot | TokenKind::LBracket | TokenKind::LParen)
                        });
                    }
                }
                TokenKind::Comma if depth == 1 => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    /// Distinguishes a Python dictionary literal `{"A": [1, 2, 3]}` from a Rust block or struct literal.
    fn looks_like_py_dict_literal(&self, lbrace_idx: usize) -> bool {
        if self.tokens.get(lbrace_idx).map(|t| t.kind) != Some(TokenKind::LBrace) {
            return false;
        }
        let Some(first) = self.tokens.get(lbrace_idx + 1) else {
            return false;
        };
        match first.kind {
            TokenKind::StringLit
            | TokenKind::RawStringLit
            | TokenKind::Number
            | TokenKind::KwTrue
            | TokenKind::KwFalse => {
                self.tokens.get(lbrace_idx + 2).map(|t| t.kind) == Some(TokenKind::Colon)
            }
            TokenKind::Minus => {
                self.tokens.get(lbrace_idx + 2).map(|t| t.kind) == Some(TokenKind::Number)
                    && self.tokens.get(lbrace_idx + 3).map(|t| t.kind) == Some(TokenKind::Colon)
            }
            _ => false,
        }
    }

    fn parse_python_root_expr(&mut self) -> Result<PyExpr, ParseError> {
        let stop = &[
            TokenKind::Semi,
            TokenKind::Comma,
            TokenKind::RParen,
            TokenKind::RBracket,
            TokenKind::RBrace,
            TokenKind::Question,
            TokenKind::Eq,
        ];
        let tok = self.peek().unwrap();
        let primary = match tok.kind {
            TokenKind::LBrace => {
                let dict = self.parse_py_dict()?;
                let expr = PyExpr::Dict(dict);
                self.parse_postfix_chain(expr, None)?
            }
            TokenKind::Tilde | TokenKind::Minus => {
                let op = self.lexeme(tok).to_owned();
                let start = tok.span.start;
                self.pos += 1;
                let operand = self.parse_py_unary_or_primary(stop)?;
                let span = Span::new(start, operand.span().end);
                PyExpr::Unary {
                    op,
                    operand: Box::new(operand),
                    span,
                }
            }
            TokenKind::LParen => {
                let start = tok.span.start;
                self.pos += 1;
                let inner = self.parse_py_value_expr(&[TokenKind::RParen])?;
                let Some(rparen) = self.peek().filter(|t| t.kind == TokenKind::RParen) else {
                    return Err(self.syntax_err(start, "unclosed `(` in Python expression"));
                };
                self.pos += 1;
                let grouped = expand_expr_span(inner, Span::new(start, rparen.span.end));
                if matches!(
                    self.peek().map(|t| t.kind),
                    Some(TokenKind::Dot | TokenKind::LBracket | TokenKind::LParen)
                ) {
                    self.parse_postfix_chain(grouped, Some(BindingKind::PythonObject))?
                } else {
                    grouped
                }
            }
            _ => {
                let name = self.lexeme(tok).to_owned();
                let binding_kind = self.scopes.lookup(&name);
                let origin = match binding_kind {
                    Some(BindingKind::PythonModule) => PyIdentOrigin::PythonModule,
                    Some(BindingKind::PythonObject) => PyIdentOrigin::PythonVariable,
                    _ => PyIdentOrigin::RustVariable,
                };
                let base = PyExpr::Ident {
                    name,
                    origin,
                    span: tok.span,
                };
                self.pos += 1;
                self.parse_postfix_chain(base, binding_kind)?
            }
        };

        // Allow binary operators (`+`, `-`, `*`, `/`, `>`, `<`, `&`, `|`, ...) on Python objects/exprs,
        // while never swallowing operators after Phase 1–3 `RuntimeBridgeApi` calls.
        let can_binop = primary.uses_phase4_syntax()
            || matches!(
                primary,
                PyExpr::Ident {
                    origin: PyIdentOrigin::PythonVariable,
                    ..
                }
            );
        if can_binop && self.peek().is_some_and(|t| py_binop_precedence(t.kind).is_some()) {
            return self.parse_py_binary_rhs(primary, 1, stop);
        }

        Ok(primary)
    }

    fn parse_postfix_chain(
        &mut self,
        base: PyExpr,
        base_binding: Option<BindingKind>,
    ) -> Result<PyExpr, ParseError> {
        let start = base.span().start;
        let mut ops = Vec::new();
        let mut is_runtime_bridge_api = false;

        while let Some(tok) = self.peek() {
            match tok.kind {
                TokenKind::Dot => {
                    let dot_pos = self.pos;
                    self.pos += 1;
                    let Some(member) = self.peek() else {
                        return Err(self.syntax_err(
                            tok.span.end,
                            "expected attribute or method name after `.`",
                        ));
                    };
                    if member.kind != TokenKind::Ident {
                        return Err(self.syntax_err(
                            member.span.start,
                            format!(
                                "expected identifier after `.`, found `{}`",
                                self.lexeme(member)
                            ),
                        ));
                    }
                    let member_name = self.lexeme(member).to_owned();
                    self.pos += 1;

                    // Detect Rust turbofish `.<method>::<...>(...)` (Phase 1–3 bridge API)
                    let mut had_turbofish = false;
                    if self.peek().map(|t| t.kind) == Some(TokenKind::ColonColon)
                        && self.peek_at(1).map(|t| t.kind) == Some(TokenKind::Lt)
                    {
                        had_turbofish = true;
                        self.pos += 1; // consume `::`
                        self.skip_angle_brackets();
                    }

                    if self.peek().map(|t| t.kind) == Some(TokenKind::LParen) {
                        let is_first_op = ops.is_empty();
                        let looks_module_bridge = is_first_op
                            && base_binding == Some(BindingKind::PythonModule)
                            && (had_turbofish || RUNTIME_BRIDGE_METHODS.contains(&member_name.as_str()));
                        let looks_object_bridge = is_first_op
                            && base_binding == Some(BindingKind::PythonObject)
                            && (had_turbofish
                                || SPY_OBJECT_BRIDGE_METHODS.contains(&member_name.as_str()));

                        if !is_first_op
                            && !is_runtime_bridge_api
                            && (had_turbofish
                                || SPY_OBJECT_CHAIN_BREAK_METHODS.contains(&member_name.as_str()))
                        {
                            // Terminate Python chain before a Rust `SpyObject` method
                            // (e.g., `df["B"].max().as_i64()?` or `arr[0:2].to_vec::<i64>()?`).
                            self.pos = dot_pos;
                            break;
                        }

                        if looks_module_bridge || looks_object_bridge {
                            // Still verify args don't use Python dict literal / keyword syntax
                            let args_start = self.pos;
                            let end = self.skip_balanced(TokenKind::LParen, TokenKind::RParen);
                            let slice_tokens = &self.tokens[args_start..self.pos];
                            let has_py_sugar =
                                self.tokens_contain_py_dict_or_kwarg(slice_tokens, args_start);
                            if !has_py_sugar {
                                is_runtime_bridge_api = true;
                                ops.push(PyAccessOp::MethodCall {
                                    name: member_name,
                                    args: Vec::new(),
                                    span: Span::new(tok.span.start, end),
                                });
                                continue;
                            }
                            // Rewind and parse as Phase 4 Python call!
                            self.pos = args_start;
                        }

                        let (args, call_end) = self.parse_py_call_args()?;
                        ops.push(PyAccessOp::MethodCall {
                            name: member_name,
                            args,
                            span: Span::new(tok.span.start, call_end),
                        });
                    } else {
                        ops.push(PyAccessOp::Attr {
                            name: member_name,
                            span: Span::new(tok.span.start, member.span.end),
                        });
                    }
                }
                TokenKind::LParen => {
                    let (args, call_end) = self.parse_py_call_args()?;
                    ops.push(PyAccessOp::Call {
                        args,
                        span: Span::new(tok.span.start, call_end),
                    });
                }
                TokenKind::LBracket => {
                    let op = self.parse_py_subscript()?;
                    ops.push(op);
                }
                _ => break,
            }
        }

        if ops.is_empty() {
            return Ok(base);
        }

        let end = match ops.last().unwrap() {
            PyAccessOp::Attr { span, .. }
            | PyAccessOp::Call { span, .. }
            | PyAccessOp::MethodCall { span, .. }
            | PyAccessOp::Index { span, .. }
            | PyAccessOp::Slice { span, .. }
            | PyAccessOp::MultiIndex { span, .. } => span.end,
        };

        let style = if is_runtime_bridge_api {
            PyExprStyle::RuntimeBridgeApi
        } else {
            PyExprStyle::PythonSyntax
        };

        Ok(PyExpr::ObjectExpr(PyObjectExpr {
            base: Box::new(base),
            ops,
            style,
            span: Span::new(start, end),
        }))
    }

    fn tokens_contain_py_dict_or_kwarg(&self, slice: &[Token], base_idx: usize) -> bool {
        let mut depth = 0usize;
        for (rel, tok) in slice.iter().enumerate() {
            match tok.kind {
                TokenKind::LParen | TokenKind::LBracket => depth += 1,
                TokenKind::RParen | TokenKind::RBracket => depth = depth.saturating_sub(1),
                TokenKind::LBrace => {
                    if self.looks_like_py_dict_literal(base_idx + rel) {
                        return true;
                    }
                    depth += 1;
                }
                TokenKind::RBrace => depth = depth.saturating_sub(1),
                TokenKind::Eq
                    if depth == 1 && rel > 0 && slice[rel - 1].kind == TokenKind::Ident =>
                {
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    fn parse_py_call_args(&mut self) -> Result<(Vec<PyCallArg>, usize), ParseError> {
        let open = self.peek().unwrap();
        debug_assert_eq!(open.kind, TokenKind::LParen);
        self.pos += 1;

        let mut args = Vec::new();
        let mut seen_keyword = false;

        while let Some(tok) = self.peek() {
            if tok.kind == TokenKind::RParen {
                let end = tok.span.end;
                self.pos += 1;
                return Ok((args, end));
            }

            // Keyword argument: `name = expr`
            if tok.kind == TokenKind::Ident
                && self.peek_at(1).map(|t| t.kind) == Some(TokenKind::Eq)
            {
                let kw_name = self.lexeme(tok).to_owned();
                let kw_start = tok.span.start;
                self.pos += 2; // consume `name` and `=`
                let value = self.parse_py_value_expr(&[TokenKind::Comma, TokenKind::RParen])?;
                let kw_end = value.span().end;
                seen_keyword = true;
                args.push(PyCallArg::Keyword {
                    name: kw_name,
                    value,
                    span: Span::new(kw_start, kw_end),
                });
            } else {
                if seen_keyword {
                    return Err(self.syntax_err(
                        tok.span.start,
                        "positional argument cannot follow keyword argument in Python call",
                    ));
                }
                let value = self.parse_py_value_expr(&[TokenKind::Comma, TokenKind::RParen])?;
                args.push(PyCallArg::Positional(value));
            }

            match self.peek().map(|t| t.kind) {
                Some(TokenKind::Comma) => {
                    self.pos += 1;
                }
                Some(TokenKind::RParen) => {}
                Some(_) => {
                    let bad = self.peek().unwrap();
                    return Err(self.syntax_err(
                        bad.span.start,
                        format!(
                            "expected `,` or `)` in Python call arguments, found `{}`",
                            self.lexeme(bad)
                        ),
                    ));
                }
                None => {
                    return Err(self.syntax_err(
                        open.span.start,
                        "unclosed `(` in Python call arguments",
                    ));
                }
            }
        }

        Err(self.syntax_err(open.span.start, "unclosed `(` in Python call arguments"))
    }

    fn parse_py_subscript(&mut self) -> Result<PyAccessOp, ParseError> {
        let open = self.peek().unwrap();
        debug_assert_eq!(open.kind, TokenKind::LBracket);
        self.pos += 1;

        if self.peek().map(|t| t.kind) == Some(TokenKind::RBracket) {
            return Err(self.syntax_err(
                open.span.start,
                "empty subscript `[]` is not valid in Python object expression",
            ));
        }

        let mut axes: Vec<PySubscriptItem> = Vec::new();
        let end_off = loop {
            if let Some(tok) = self.peek()
                && tok.kind == TokenKind::RBracket
            {
                let end = tok.span.end;
                self.pos += 1;
                break end;
            }

            let axis = self.parse_py_subscript_axis(open.span.start)?;
            axes.push(axis);

            match self.peek().map(|t| t.kind) {
                Some(TokenKind::Comma) => {
                    self.pos += 1;
                }
                Some(TokenKind::RBracket) => {
                    let end = self.peek().unwrap().span.end;
                    self.pos += 1;
                    break end;
                }
                Some(_) => {
                    let bad = self.peek().unwrap();
                    return Err(self.syntax_err(
                        bad.span.start,
                        format!(
                            "expected `:`, `,`, or `]` in Python subscript, found `{}`",
                            self.lexeme(bad)
                        ),
                    ));
                }
                None => {
                    return Err(self.syntax_err(
                        open.span.start,
                        "unclosed `[` in Python subscript expression",
                    ));
                }
            }
        };

        let span = Span::new(open.span.start, end_off);
        if axes.len() == 1 {
            return Ok(match axes.pop().unwrap() {
                PySubscriptItem::Index(key) => PyAccessOp::Index {
                    key: Box::new(key),
                    span,
                },
                PySubscriptItem::Slice { start, stop, step } => PyAccessOp::Slice {
                    start,
                    stop,
                    step,
                    span,
                },
            });
        }

        Ok(PyAccessOp::MultiIndex { items: axes, span })
    }

    fn parse_py_subscript_axis(&mut self, open_off: usize) -> Result<PySubscriptItem, ParseError> {
        let mut parts: Vec<Option<PyExpr>> = Vec::new();
        let mut is_slice = false;

        loop {
            let Some(tok) = self.peek() else {
                return Err(self.syntax_err(
                    open_off,
                    "unclosed `[` in Python subscript expression",
                ));
            };
            if matches!(tok.kind, TokenKind::RBracket | TokenKind::Comma) {
                if is_slice {
                    parts.push(None);
                    return self.build_slice_item(open_off, parts);
                }
                let key = parts
                    .into_iter()
                    .next()
                    .flatten()
                    .ok_or_else(|| self.syntax_err(open_off, "missing subscript index"))?;
                return Ok(PySubscriptItem::Index(key));
            }
            if tok.kind == TokenKind::Colon {
                is_slice = true;
                parts.push(None);
                self.pos += 1;
                continue;
            }
            if tok.kind == TokenKind::ColonColon {
                is_slice = true;
                parts.push(None);
                parts.push(None);
                self.pos += 1;
                continue;
            }

            let expr = self.parse_py_value_expr(&[
                TokenKind::Colon,
                TokenKind::ColonColon,
                TokenKind::Comma,
                TokenKind::RBracket,
            ])?;
            match self.peek().map(|t| t.kind) {
                Some(TokenKind::Colon) => {
                    is_slice = true;
                    parts.push(Some(expr));
                    self.pos += 1;
                }
                Some(TokenKind::ColonColon) => {
                    is_slice = true;
                    parts.push(Some(expr));
                    parts.push(None);
                    self.pos += 1;
                }
                Some(TokenKind::RBracket | TokenKind::Comma) => {
                    if is_slice {
                        parts.push(Some(expr));
                        return self.build_slice_item(open_off, parts);
                    }
                    return Ok(PySubscriptItem::Index(expr));
                }
                Some(_) => {
                    let bad = self.peek().unwrap();
                    return Err(self.syntax_err(
                        bad.span.start,
                        format!(
                            "expected `:`, `,`, or `]` in Python subscript, found `{}`",
                            self.lexeme(bad)
                        ),
                    ));
                }
                None => {
                    return Err(self.syntax_err(
                        open_off,
                        "unclosed `[` in Python subscript expression",
                    ));
                }
            }
        }
    }

    fn build_slice_item(
        &self,
        start_off: usize,
        mut parts: Vec<Option<PyExpr>>,
    ) -> Result<PySubscriptItem, ParseError> {
        if parts.len() > 3 {
            return Err(self.syntax_err(
                start_off,
                "Python slice accepts at most two `:` separators (`start:stop:step`)",
            ));
        }
        let step = if parts.len() == 3 {
            parts.pop().flatten().map(Box::new)
        } else {
            None
        };
        let stop = if parts.len() >= 2 {
            parts.pop().flatten().map(Box::new)
        } else {
            None
        };
        let start = parts.pop().flatten().map(Box::new);
        Ok(PySubscriptItem::Slice { start, stop, step })
    }

    fn parse_py_dict(&mut self) -> Result<PyDictLiteral, ParseError> {
        let open = self.peek().unwrap();
        debug_assert_eq!(open.kind, TokenKind::LBrace);
        self.pos += 1;

        let mut entries = Vec::new();
        while let Some(tok) = self.peek() {
            if tok.kind == TokenKind::RBrace {
                let end = tok.span.end;
                self.pos += 1;
                return Ok(PyDictLiteral {
                    entries,
                    span: Span::new(open.span.start, end),
                });
            }

            let key = self.parse_py_value_expr(&[TokenKind::Colon, TokenKind::RBrace, TokenKind::Comma])?;
            let Some(colon) = self.peek().filter(|t| t.kind == TokenKind::Colon) else {
                let off = self
                    .peek()
                    .map(|t| t.span.start)
                    .unwrap_or(key.span().end);
                return Err(self.syntax_err(
                    off,
                    "expected `:` after Python dictionary key",
                ));
            };
            let _ = colon;
            self.pos += 1; // consume `:`

            if matches!(
                self.peek().map(|t| t.kind),
                Some(TokenKind::RBrace | TokenKind::Comma) | None
            ) {
                let off = self.peek().map(|t| t.span.start).unwrap_or(self.eof_offset());
                return Err(self.syntax_err(
                    off,
                    "expected value expression after `:` in Python dictionary literal",
                ));
            }

            let value = self.parse_py_value_expr(&[TokenKind::Comma, TokenKind::RBrace])?;
            let entry_span = Span::new(key.span().start, value.span().end);
            entries.push(PyDictEntry {
                key,
                value,
                span: entry_span,
            });

            match self.peek().map(|t| t.kind) {
                Some(TokenKind::Comma) => {
                    self.pos += 1;
                }
                Some(TokenKind::RBrace) => {}
                Some(_) => {
                    let bad = self.peek().unwrap();
                    return Err(self.syntax_err(
                        bad.span.start,
                        format!(
                            "expected `,` or `}}` in Python dictionary literal, found `{}`",
                            self.lexeme(bad)
                        ),
                    ));
                }
                None => {
                    return Err(self.syntax_err(
                        open.span.start,
                        "unclosed `{` in Python dictionary literal",
                    ));
                }
            }
        }

        Err(self.syntax_err(open.span.start, "unclosed `{` in Python dictionary literal"))
    }

    fn parse_py_list(&mut self) -> Result<PyListLiteral, ParseError> {
        let open = self.peek().unwrap();
        debug_assert_eq!(open.kind, TokenKind::LBracket);
        self.pos += 1;

        let mut elements = Vec::new();
        while let Some(tok) = self.peek() {
            if tok.kind == TokenKind::RBracket {
                let end = tok.span.end;
                self.pos += 1;
                return Ok(PyListLiteral {
                    elements,
                    span: Span::new(open.span.start, end),
                });
            }

            let elem = self.parse_py_value_expr(&[TokenKind::Comma, TokenKind::RBracket])?;
            elements.push(elem);

            match self.peek().map(|t| t.kind) {
                Some(TokenKind::Comma) => {
                    self.pos += 1;
                }
                Some(TokenKind::RBracket) => {}
                Some(_) => {
                    let bad = self.peek().unwrap();
                    return Err(self.syntax_err(
                        bad.span.start,
                        format!(
                            "expected `,` or `]` in Python list literal, found `{}`",
                            self.lexeme(bad)
                        ),
                    ));
                }
                None => {
                    return Err(self.syntax_err(
                        open.span.start,
                        "unclosed `[` in Python list literal",
                    ));
                }
            }
        }

        Err(self.syntax_err(open.span.start, "unclosed `[` in Python list literal"))
    }

    /// Parses a Python value expression (used in call args, dict keys/values, lists, subscripts),
    /// supporting operator precedence for Python binary expressions (`df["B"] > 4`, `df["A"] + df["B"] * 2`)
    /// while keeping pure Rust arithmetic (`1 + 2`, `calculate(10) + 1`) as native `PyExpr::RustExpr`.
    fn parse_py_value_expr(&mut self, stop_tokens: &[TokenKind]) -> Result<PyExpr, ParseError> {
        let Some(tok) = self.peek() else {
            return Err(self.syntax_err(
                self.eof_offset(),
                "unexpected end of file in Python expression",
            ));
        };
        let expr_start = tok.span.start;
        let lhs = self.parse_py_unary_or_primary(stop_tokens)?;

        let Some(next) = self.peek() else {
            return Ok(lhs);
        };
        if stop_tokens.contains(&next.kind) {
            return Ok(lhs);
        }

        if py_binop_precedence(next.kind).is_some() {
            let expr = self.parse_py_binary_rhs(lhs, 1, stop_tokens)?;
            if !expr_contains_python_value(&expr) {
                // Pure Rust binary expression inside a Python container/arg (`1 + 2`, `n * 3`)
                let span = expr.span();
                return Ok(PyExpr::RustExpr {
                    source: self.source[span.start..span.end].trim().to_owned(),
                    span,
                });
            }
            return Ok(expr);
        }

        self.maybe_absorb_rust_tail(lhs, expr_start, stop_tokens)
    }

    fn parse_py_binary_rhs(
        &mut self,
        mut lhs: PyExpr,
        min_prec: u8,
        stop_tokens: &[TokenKind],
    ) -> Result<PyExpr, ParseError> {
        while let Some(op_tok) = self.peek() {
            if stop_tokens.contains(&op_tok.kind) {
                break;
            }
            let Some(prec) = py_binop_precedence(op_tok.kind) else {
                break;
            };
            if prec < min_prec {
                break;
            }

            let op_str = self.lexeme(op_tok).to_owned();
            self.pos += 1;
            let mut rhs = self.parse_py_unary_or_primary(stop_tokens)?;

            while let Some(next_tok) = self.peek() {
                if stop_tokens.contains(&next_tok.kind) {
                    break;
                }
                let Some(next_prec) = py_binop_precedence(next_tok.kind) else {
                    break;
                };
                if next_prec > prec {
                    rhs = self.parse_py_binary_rhs(rhs, next_prec, stop_tokens)?;
                } else {
                    break;
                }
            }

            let span = Span::new(lhs.span().start, rhs.span().end);
            lhs = PyExpr::Binary {
                op: op_str,
                left: Box::new(lhs),
                right: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_py_unary_or_primary(&mut self, stop_tokens: &[TokenKind]) -> Result<PyExpr, ParseError> {
        let Some(tok) = self.peek() else {
            return Err(self.syntax_err(
                self.eof_offset(),
                "unexpected end of file in Python expression",
            ));
        };
        let expr_start = tok.span.start;

        let primary = match tok.kind {
            TokenKind::LBrace => {
                let dict = self.parse_py_dict()?;
                PyExpr::Dict(dict)
            }
            TokenKind::LBracket => {
                let list = self.parse_py_list()?;
                PyExpr::List(list)
            }
            TokenKind::LParen => {
                self.pos += 1;
                let mut elements = Vec::new();
                let mut is_tuple = false;
                while let Some(inner) = self.peek() {
                    if inner.kind == TokenKind::RParen {
                        let end = inner.span.end;
                        self.pos += 1;
                        let grouped = if !is_tuple && elements.len() == 1 {
                            expand_expr_span(elements.pop().unwrap(), Span::new(expr_start, end))
                        } else {
                            PyExpr::Tuple {
                                elements,
                                span: Span::new(expr_start, end),
                            }
                        };
                        if matches!(
                            self.peek().map(|t| t.kind),
                            Some(TokenKind::Dot | TokenKind::LBracket | TokenKind::LParen)
                        ) {
                            return self.parse_postfix_chain(grouped, Some(BindingKind::PythonObject));
                        }
                        return Ok(grouped);
                    }
                    let elem = self.parse_py_value_expr(&[TokenKind::Comma, TokenKind::RParen])?;
                    elements.push(elem);
                    if self.peek().map(|t| t.kind) == Some(TokenKind::Comma) {
                        is_tuple = true;
                        self.pos += 1;
                    } else if self.peek().map(|t| t.kind) != Some(TokenKind::RParen) {
                        let off = self.peek().map(|t| t.span.start).unwrap_or(self.eof_offset());
                        return Err(self.syntax_err(off, "expected `,` or `)` in tuple expression"));
                    }
                }
                return Err(self.syntax_err(expr_start, "unclosed `(` in Python expression"));
            }
            TokenKind::StringLit | TokenKind::RawStringLit => {
                self.pos += 1;
                PyExpr::String {
                    raw: self.lexeme(tok).to_owned(),
                    span: tok.span,
                }
            }
            TokenKind::Number => {
                self.pos += 1;
                let raw = self.lexeme(tok).to_owned();
                let is_float = !raw.starts_with("0x")
                    && !raw.starts_with("0X")
                    && (raw.contains('.') || raw.contains('e') || raw.contains('E'));
                if is_float {
                    PyExpr::Float { raw, span: tok.span }
                } else {
                    PyExpr::Int { raw, span: tok.span }
                }
            }
            TokenKind::KwTrue => {
                self.pos += 1;
                PyExpr::Bool {
                    value: true,
                    span: tok.span,
                }
            }
            TokenKind::KwFalse => {
                self.pos += 1;
                PyExpr::Bool {
                    value: false,
                    span: tok.span,
                }
            }
            TokenKind::Minus | TokenKind::Bang | TokenKind::Tilde => {
                let op = self.lexeme(tok).to_owned();
                self.pos += 1;
                let operand = self.parse_py_unary_or_primary(stop_tokens)?;
                let span = Span::new(expr_start, operand.span().end);
                PyExpr::Unary {
                    op,
                    operand: Box::new(operand),
                    span,
                }
            }
            TokenKind::Ident => {
                let word = self.lexeme(tok);
                if word == "None" {
                    self.pos += 1;
                    PyExpr::NoneLit { span: tok.span }
                } else if word == "True" || word == "False" {
                    self.pos += 1;
                    PyExpr::Bool {
                        value: word == "True",
                        span: tok.span,
                    }
                } else if word == "not" {
                    self.pos += 1;
                    let operand = self.parse_py_unary_or_primary(stop_tokens)?;
                    let span = Span::new(expr_start, operand.span().end);
                    PyExpr::Unary {
                        op: "not".to_owned(),
                        operand: Box::new(operand),
                        span,
                    }
                } else if self.peek_at(1).map(|t| t.kind) == Some(TokenKind::ColonColon)
                    || self.peek_at(1).map(|t| t.kind) == Some(TokenKind::Bang)
                {
                    // Rust path expression (`std::f64::consts::PI`) or Rust macro (`vec![1, 2]`)
                    return Ok(self.consume_rust_value_expr(expr_start, stop_tokens));
                } else {
                    let binding = self.scopes.lookup(word);
                    let origin = match binding {
                        Some(BindingKind::PythonModule) => PyIdentOrigin::PythonModule,
                        Some(BindingKind::PythonObject) => PyIdentOrigin::PythonVariable,
                        _ => PyIdentOrigin::RustVariable,
                    };
                    self.pos += 1;
                    let ident = PyExpr::Ident {
                        name: word.to_owned(),
                        origin,
                        span: tok.span,
                    };
                    if matches!(
                        binding,
                        Some(BindingKind::PythonModule | BindingKind::PythonObject)
                    ) && matches!(
                        self.peek().map(|t| t.kind),
                        Some(TokenKind::Dot | TokenKind::LBracket | TokenKind::LParen)
                    ) {
                        self.parse_postfix_chain(ident, binding)?
                    } else if matches!(
                        self.peek().map(|t| t.kind),
                        Some(TokenKind::LParen | TokenKind::Dot | TokenKind::LBracket)
                    ) {
                        // Rust function/method/index call inside a Python argument (e.g., `calculate(10)`)
                        return Ok(self.consume_rust_value_expr(expr_start, stop_tokens));
                    } else {
                        ident
                    }
                }
            }
            _ => {
                // Arbitrary Rust expression embedded in a Python container/call (e.g., `&x`)
                return Ok(self.consume_rust_value_expr(expr_start, stop_tokens));
            }
        };

        // Allow postfix chaining on dicts/lists/tuples (e.g. `{"A": 1}["A"]`)
        if matches!(
            primary,
            PyExpr::Dict(_) | PyExpr::List(_) | PyExpr::Tuple { .. }
        ) && matches!(
            self.peek().map(|t| t.kind),
            Some(TokenKind::Dot | TokenKind::LBracket | TokenKind::LParen)
        ) {
            return self.parse_postfix_chain(primary, Some(BindingKind::PythonObject));
        }

        Ok(primary)
    }

    fn maybe_absorb_rust_tail(
        &mut self,
        expr: PyExpr,
        expr_start: usize,
        stop_tokens: &[TokenKind],
    ) -> Result<PyExpr, ParseError> {
        let Some(next) = self.peek() else {
            return Ok(expr);
        };
        if stop_tokens.contains(&next.kind) {
            return Ok(expr);
        }
        // Binary operators or Rust `as` casts wrap into a Rust expression slice
        if matches!(
            next.kind,
            TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Star
                | TokenKind::Slash
                | TokenKind::Percent
                | TokenKind::EqEq
                | TokenKind::BangEq
                | TokenKind::Lt
                | TokenKind::LtEq
                | TokenKind::Gt
                | TokenKind::GtEq
                | TokenKind::AndAnd
                | TokenKind::OrOr
                | TokenKind::And
                | TokenKind::Or
                | TokenKind::Caret
                | TokenKind::Shl
                | TokenKind::Shr
                | TokenKind::KwAs
                | TokenKind::DotDot
                | TokenKind::DotDotEq
        ) {
            return Ok(self.consume_rust_value_expr(expr_start, stop_tokens));
        }
        Ok(expr)
    }

    fn consume_rust_value_expr(&mut self, expr_start: usize, stop_tokens: &[TokenKind]) -> PyExpr {
        while let Some(tok) = self.peek() {
            if stop_tokens.contains(&tok.kind) {
                break;
            }
            if matches!(
                tok.kind,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace | TokenKind::Semi
            ) {
                break;
            }
            self.advance_balanced_one();
        }
        let end = self
            .tokens
            .get(self.pos.saturating_sub(1))
            .map(|t| t.span.end)
            .unwrap_or(expr_start);
        let span = Span::new(expr_start, end.max(expr_start));
        PyExpr::RustExpr {
            source: self.source[span.start..span.end].trim().to_owned(),
            span,
        }
    }

    fn record_python_expr(&mut self, expr: &PyExpr) {
        self.ast.python_exprs.push(expr.clone());
        collect_dicts_and_lists(expr, &mut self.ast.python_dicts, &mut self.ast.python_lists);
        if expr.uses_phase4_syntax() {
            let kind = match expr {
                PyExpr::Dict(_) => "Python dictionary literal",
                PyExpr::List(_) => "Python list literal",
                PyExpr::NoneLit { .. } => "Python `None` literal",
                PyExpr::ObjectExpr(_) => "Python object expression",
                _ => "Python expression",
            };
            let span = expr.span();
            let snippet = self.source[span.start..span.end]
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_owned();
            self.ast.phase4_syntax_nodes.push(Phase4SyntaxNode {
                kind,
                snippet,
                span,
            });
        }
    }

    fn consume_optional_semi(&mut self) -> bool {
        if self.peek().map(|t| t.kind) == Some(TokenKind::Semi) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn skip_until_semi(&mut self) -> usize {
        while let Some(tok) = self.peek() {
            if tok.kind == TokenKind::Semi {
                let end = tok.span.end;
                self.pos += 1;
                return end;
            }
            self.advance_balanced_one();
        }
        self.eof_offset()
    }

    fn register_let_pattern_bindings(&mut self, pattern: &str, kind: BindingKind) {
        if is_simple_ident(pattern) {
            self.scopes.insert(pattern.to_owned(), kind);
        } else if let Some(idents) = extract_tuple_pattern_idents(pattern) {
            for ident in idents {
                if is_simple_ident(ident) {
                    self.scopes.insert(ident.to_owned(), kind);
                }
            }
        }
    }

    fn scan_rust_stmt_for_python(&mut self) -> Result<(Vec<PyExpr>, usize), ParseError> {
        let mut embedded = Vec::new();
        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        while let Some(tok) = self.peek() {
            match tok.kind {
                TokenKind::Semi if paren_depth == 0 && bracket_depth == 0 => {
                    let end = tok.span.end;
                    self.pos += 1;
                    return Ok((embedded, end));
                }
                TokenKind::RBrace if paren_depth == 0 && bracket_depth == 0 => {
                    let end = self
                        .tokens
                        .get(self.pos.saturating_sub(1))
                        .map(|t| t.span.end)
                        .unwrap_or(tok.span.start);
                    return Ok((embedded, end));
                }
                TokenKind::Ident
                    if self.peek_at(1).map(|t| t.kind) == Some(TokenKind::Bang)
                        && matches!(self.lexeme(tok), "py_dict" | "py_list") =>
                {
                    self.pos += 2;
                    let _ = self.skip_macro_tail(tok.span.end);
                }
                _ if self.starts_python_expr(self.pos) => {
                    let expr = self.parse_python_root_expr()?;
                    self.record_python_expr(&expr);
                    embedded.push(expr);
                }
                TokenKind::LParen => {
                    paren_depth += 1;
                    self.pos += 1;
                }
                TokenKind::RParen => {
                    paren_depth = paren_depth.saturating_sub(1);
                    self.pos += 1;
                }
                TokenKind::LBracket => {
                    bracket_depth += 1;
                    self.pos += 1;
                }
                TokenKind::RBracket => {
                    bracket_depth = bracket_depth.saturating_sub(1);
                    self.pos += 1;
                }
                TokenKind::LBrace => {
                    // Preserve nested Rust blocks verbatim so shadowed inner bindings stay safe.
                    let _ = self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
        Ok((embedded, self.eof_offset()))
    }

    fn skip_rust_statement(&mut self) -> usize {
        while let Some(tok) = self.peek() {
            match tok.kind {
                TokenKind::Semi => {
                    let end = tok.span.end;
                    self.pos += 1;
                    return end;
                }
                TokenKind::RBrace => {
                    return self
                        .tokens
                        .get(self.pos.saturating_sub(1))
                        .map(|t| t.span.end)
                        .unwrap_or(tok.span.start);
                }
                _ => self.advance_balanced_one(),
            }
        }
        self.eof_offset()
    }

    fn skip_rust_item_body(&mut self) -> usize {
        while let Some(tok) = self.peek() {
            match tok.kind {
                TokenKind::Semi => {
                    let end = tok.span.end;
                    self.pos += 1;
                    return end;
                }
                TokenKind::LBrace => {
                    return self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
                }
                _ => self.advance_balanced_one(),
            }
        }
        self.eof_offset()
    }

    fn skip_macro_tail(&mut self, fallback_end: usize) -> usize {
        let Some(tok) = self.peek() else {
            return fallback_end;
        };
        let end = match tok.kind {
            TokenKind::LParen => self.skip_balanced(TokenKind::LParen, TokenKind::RParen),
            TokenKind::LBracket => self.skip_balanced(TokenKind::LBracket, TokenKind::RBracket),
            TokenKind::LBrace => self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace),
            _ => {
                self.pos += 1;
                tok.span.end
            }
        };
        if self.peek().map(|t| t.kind) == Some(TokenKind::Semi) {
            let s = self.peek().unwrap().span.end;
            self.pos += 1;
            return s;
        }
        end
    }

    fn advance_balanced_one(&mut self) {
        let Some(tok) = self.peek() else {
            return;
        };
        match tok.kind {
            TokenKind::LParen => {
                let _ = self.skip_balanced(TokenKind::LParen, TokenKind::RParen);
            }
            TokenKind::LBracket => {
                let _ = self.skip_balanced(TokenKind::LBracket, TokenKind::RBracket);
            }
            TokenKind::LBrace => {
                let _ = self.skip_balanced(TokenKind::LBrace, TokenKind::RBrace);
            }
            _ => self.pos += 1,
        }
    }

    fn skip_balanced(&mut self, open: TokenKind, close: TokenKind) -> usize {
        let mut depth = 0usize;
        let mut last_end = self.eof_offset();
        while let Some(tok) = self.peek() {
            last_end = tok.span.end;
            self.pos += 1;
            if tok.kind == open {
                depth += 1;
            } else if tok.kind == close {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return last_end;
                }
            }
        }
        last_end
    }

    fn skip_angle_brackets(&mut self) {
        let mut depth = 0usize;
        while let Some(tok) = self.peek() {
            self.pos += 1;
            match tok.kind {
                TokenKind::Lt => depth += 1,
                TokenKind::Gt => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return;
                    }
                }
                TokenKind::Shr => {
                    depth = depth.saturating_sub(2);
                    if depth == 0 {
                        return;
                    }
                }
                _ => {}
            }
        }
    }
}

fn collect_dicts_and_lists(
    expr: &PyExpr,
    dicts: &mut Vec<PyDictLiteral>,
    lists: &mut Vec<PyListLiteral>,
) {
    match expr {
        PyExpr::Dict(dict) => {
            dicts.push(dict.clone());
            for entry in &dict.entries {
                collect_dicts_and_lists(&entry.key, dicts, lists);
                collect_dicts_and_lists(&entry.value, dicts, lists);
            }
        }
        PyExpr::List(list) => {
            lists.push(list.clone());
            for elem in &list.elements {
                collect_dicts_and_lists(elem, dicts, lists);
            }
        }
        PyExpr::Tuple { elements, .. } => {
            for elem in elements {
                collect_dicts_and_lists(elem, dicts, lists);
            }
        }
        PyExpr::Unary { operand, .. } => {
            collect_dicts_and_lists(operand, dicts, lists);
        }
        PyExpr::Binary { left, right, .. } => {
            collect_dicts_and_lists(left, dicts, lists);
            collect_dicts_and_lists(right, dicts, lists);
        }
        PyExpr::ObjectExpr(obj) => {
            collect_dicts_and_lists(&obj.base, dicts, lists);
            for op in &obj.ops {
                match op {
                    PyAccessOp::Call { args, .. } | PyAccessOp::MethodCall { args, .. } => {
                        for arg in args {
                            match arg {
                                PyCallArg::Positional(e) | PyCallArg::Keyword { value: e, .. } => {
                                    collect_dicts_and_lists(e, dicts, lists);
                                }
                            }
                        }
                    }
                    PyAccessOp::Index { key, .. } => collect_dicts_and_lists(key, dicts, lists),
                    PyAccessOp::Slice {
                        start, stop, step, ..
                    } => {
                        if let Some(s) = start {
                            collect_dicts_and_lists(s, dicts, lists);
                        }
                        if let Some(e) = stop {
                            collect_dicts_and_lists(e, dicts, lists);
                        }
                        if let Some(st) = step {
                            collect_dicts_and_lists(st, dicts, lists);
                        }
                    }
                    PyAccessOp::MultiIndex { items, .. } => {
                        for item in items {
                            match item {
                                PySubscriptItem::Index(e) => collect_dicts_and_lists(e, dicts, lists),
                                PySubscriptItem::Slice { start, stop, step } => {
                                    if let Some(s) = start {
                                        collect_dicts_and_lists(s, dicts, lists);
                                    }
                                    if let Some(e) = stop {
                                        collect_dicts_and_lists(e, dicts, lists);
                                    }
                                    if let Some(st) = step {
                                        collect_dicts_and_lists(st, dicts, lists);
                                    }
                                }
                            }
                        }
                    }
                    PyAccessOp::Attr { .. } => {}
                }
            }
        }
        PyExpr::Ident { .. }
        | PyExpr::Int { .. }
        | PyExpr::Float { .. }
        | PyExpr::Bool { .. }
        | PyExpr::String { .. }
        | PyExpr::NoneLit { .. }
        | PyExpr::RustExpr { .. } => {}
    }
}

fn expand_expr_span(mut expr: PyExpr, outer: Span) -> PyExpr {
    let widen = |s: &mut Span| {
        s.start = s.start.min(outer.start);
        s.end = s.end.max(outer.end);
    };
    match &mut expr {
        PyExpr::Ident { span, .. }
        | PyExpr::Int { span, .. }
        | PyExpr::Float { span, .. }
        | PyExpr::Bool { span, .. }
        | PyExpr::String { span, .. }
        | PyExpr::NoneLit { span }
        | PyExpr::RustExpr { span, .. }
        | PyExpr::Tuple { span, .. }
        | PyExpr::Unary { span, .. }
        | PyExpr::Binary { span, .. } => widen(span),
        PyExpr::Dict(d) => widen(&mut d.span),
        PyExpr::List(l) => widen(&mut l.span),
        PyExpr::ObjectExpr(o) => widen(&mut o.span),
    }
    expr
}

fn py_binop_precedence(kind: TokenKind) -> Option<u8> {
    match kind {
        TokenKind::Or => Some(1),
        TokenKind::Caret => Some(2),
        TokenKind::And => Some(3),
        TokenKind::EqEq
        | TokenKind::BangEq
        | TokenKind::Lt
        | TokenKind::LtEq
        | TokenKind::Gt
        | TokenKind::GtEq => Some(4),
        TokenKind::Plus | TokenKind::Minus => Some(5),
        TokenKind::Star | TokenKind::Slash | TokenKind::Percent => Some(6),
        _ => None,
    }
}

fn expr_contains_python_value(expr: &PyExpr) -> bool {
    match expr {
        PyExpr::Ident {
            origin: PyIdentOrigin::PythonVariable | PyIdentOrigin::PythonModule,
            ..
        }
        | PyExpr::Dict(_)
        | PyExpr::List(_)
        | PyExpr::NoneLit { .. } => true,
        PyExpr::ObjectExpr(o) => o.style == PyExprStyle::PythonSyntax,
        PyExpr::Unary { op, operand, .. } => {
            op == "~" || op == "not" || expr_contains_python_value(operand)
        }
        PyExpr::Binary { left, right, .. } => {
            expr_contains_python_value(left) || expr_contains_python_value(right)
        }
        PyExpr::Tuple { elements, .. } => elements.iter().any(expr_contains_python_value),
        _ => false,
    }
}

fn is_simple_ident(name: &str) -> bool {
    !name.is_empty()
        && name != "_"
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_spy_object_type_annotation(ty: &str) -> bool {
    let trimmed = ty.trim();
    trimmed == "SpyObject" || trimmed.ends_with("::SpyObject")
}

fn extract_tuple_pattern_idents(pattern: &str) -> Option<Vec<&str>> {
    let trimmed = pattern.trim();
    let inner = trimmed.strip_prefix('(')?.strip_suffix(')')?;
    if inner.contains('(') || inner.contains('[') || inner.contains('{') {
        return None;
    }
    let mut idents = Vec::new();
    for part in inner.split(',') {
        let piece = part.trim();
        if piece.is_empty() {
            continue;
        }
        let clean = piece.strip_prefix("mut ").map(str::trim).unwrap_or(piece);
        if clean == "_" || is_simple_ident(clean) {
            idents.push(clean);
        } else {
            return None;
        }
    }
    if idents.is_empty() {
        None
    } else {
        Some(idents)
    }
}

fn try_parse_python_use(
    source: &str,
    tokens: &[Token],
    use_idx: usize,
    line_index: &LineIndex,
) -> Result<Option<(PythonImportStatement, usize)>, ParseError> {
    let Some(first) = tokens.get(use_idx + 1) else {
        return Ok(None);
    };
    if first.kind != TokenKind::Ident || first.lexeme(source) != "python" {
        return Ok(None);
    }

    let Some(colon) = tokens.get(use_idx + 2) else {
        return Err(ParseError::SyntaxError {
            location: line_index.location(first.span.end),
            message: "expected `::` after `use python`".to_owned(),
        });
    };
    if colon.kind != TokenKind::ColonColon {
        return Err(ParseError::SyntaxError {
            location: line_index.location(colon.span.start),
            message: format!(
                "expected `::` after `python`, found `{}`",
                colon.lexeme(source)
            ),
        });
    }

    let mut idx = use_idx + 3;
    let mut prefix: Vec<String> = Vec::new();
    let mut imports = Vec::new();

    loop {
        let Some(tok) = tokens.get(idx) else {
            return Err(ParseError::SyntaxError {
                location: line_index.location(tokens[use_idx].span.start),
                message: "unterminated `use python::...` import".to_owned(),
            });
        };

        if tok.kind == TokenKind::LBrace {
            idx += 1;
            while let Some(item) = tokens.get(idx) {
                if item.kind == TokenKind::RBrace {
                    idx += 1;
                    break;
                }
                let mut module_path = prefix.clone();
                let mut item_end;
                loop {
                    let Some(seg) = tokens.get(idx) else {
                        return Err(ParseError::SyntaxError {
                            location: line_index.location(tokens[use_idx].span.start),
                            message: "unterminated `use python::{...}` import".to_owned(),
                        });
                    };
                    if seg.kind != TokenKind::Ident {
                        return Err(ParseError::SyntaxError {
                            location: line_index.location(seg.span.start),
                            message: format!(
                                "expected Python module identifier inside `{{...}}`, found `{}`",
                                seg.lexeme(source)
                            ),
                        });
                    }
                    module_path.push(seg.lexeme(source).to_owned());
                    item_end = seg.span.end;
                    idx += 1;
                    if tokens.get(idx).map(|t| t.kind) == Some(TokenKind::ColonColon) {
                        idx += 1;
                    } else {
                        break;
                    }
                }

                let mut alias = module_path.last().cloned().unwrap_or_default();
                if tokens.get(idx).map(|t| t.kind) == Some(TokenKind::KwAs) {
                    let (alias_name, alias_end, next) =
                        parse_alias(source, tokens, idx, line_index)?;
                    alias = alias_name;
                    item_end = alias_end;
                    idx = next;
                }

                imports.push(PythonImport {
                    module_path,
                    alias,
                    span: Span::new(tokens[use_idx].span.start, item_end),
                });

                if tokens.get(idx).map(|t| t.kind) == Some(TokenKind::Comma) {
                    idx += 1;
                }
            }

            let Some(semi) = tokens.get(idx).filter(|t| t.kind == TokenKind::Semi) else {
                let loc = tokens
                    .get(idx)
                    .map(|t| line_index.location(t.span.start))
                    .unwrap_or_else(|| line_index.location(tokens[use_idx].span.start));
                return Err(ParseError::SyntaxError {
                    location: loc,
                    message: "expected `;` after `use python::{...}` import".to_owned(),
                });
            };
            if imports.is_empty() {
                return Err(ParseError::SyntaxError {
                    location: line_index.location(tokens[use_idx].span.start),
                    message: "empty `use python::{}` import list".to_owned(),
                });
            }
            let stmt = PythonImportStatement {
                span: Span::new(tokens[use_idx].span.start, semi.span.end),
                imports,
            };
            return Ok(Some((stmt, idx + 1)));
        }

        if tok.kind != TokenKind::Ident {
            return Err(ParseError::SyntaxError {
                location: line_index.location(tok.span.start),
                message: format!(
                    "expected Python module name after `::`, found `{}`",
                    tok.lexeme(source)
                ),
            });
        }
        prefix.push(tok.lexeme(source).to_owned());
        let end = tok.span.end;
        idx += 1;

        match tokens.get(idx).map(|t| t.kind) {
            Some(TokenKind::ColonColon) => {
                idx += 1;
            }
            Some(TokenKind::KwAs) => {
                let (alias, alias_end, next) = parse_alias(source, tokens, idx, line_index)?;
                idx = next;

                let Some(semi) = tokens.get(idx).filter(|t| t.kind == TokenKind::Semi) else {
                    let loc = tokens
                        .get(idx)
                        .map(|t| line_index.location(t.span.start))
                        .unwrap_or_else(|| line_index.location(alias_end));
                    return Err(ParseError::SyntaxError {
                        location: loc,
                        message: "expected `;` at end of Python import".to_owned(),
                    });
                };

                let span = Span::new(tokens[use_idx].span.start, semi.span.end);
                imports.push(PythonImport {
                    module_path: prefix,
                    alias,
                    span,
                });
                return Ok(Some((PythonImportStatement { span, imports }, idx + 1)));
            }
            Some(TokenKind::Semi) => {
                let alias = prefix.last().cloned().unwrap_or_default();
                let span = Span::new(tokens[use_idx].span.start, tokens[idx].span.end);
                imports.push(PythonImport {
                    module_path: prefix,
                    alias,
                    span,
                });
                return Ok(Some((PythonImportStatement { span, imports }, idx + 1)));
            }
            _ => {
                let loc = tokens
                    .get(idx)
                    .map(|t| line_index.location(t.span.start))
                    .unwrap_or_else(|| line_index.location(end));
                return Err(ParseError::SyntaxError {
                    location: loc,
                    message: "expected `::`, `as`, or `;` in `use python::...`".to_owned(),
                });
            }
        }
    }
}

fn parse_alias(
    source: &str,
    tokens: &[Token],
    as_idx: usize,
    line_index: &LineIndex,
) -> Result<(String, usize, usize), ParseError> {
    let Some(alias_tok) = tokens.get(as_idx + 1) else {
        return Err(ParseError::SyntaxError {
            location: line_index.location(tokens[as_idx].span.end),
            message: "expected alias identifier after `as`".to_owned(),
        });
    };
    if alias_tok.kind != TokenKind::Ident {
        return Err(ParseError::SyntaxError {
            location: line_index.location(alias_tok.span.start),
            message: format!(
                "expected alias identifier after `as`, found `{}`",
                alias_tok.lexeme(source)
            ),
        });
    }
    Ok((
        alias_tok.lexeme(source).to_owned(),
        alias_tok.span.end,
        as_idx + 2,
    ))
}

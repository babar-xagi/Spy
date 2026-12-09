# 🔍 Mixed Syntax, Parser & Code Generator Guide (Phases 4–5)

In **Phases 4–5**, SPY pairs its custom mixed Rust + Python-style parser (`spy-parser`) with its single-GIL Rust code generator and source mapper (`spy-codegen`), letting you **parse, check, compile, and run** native Rust alongside natural Python dictionaries, lists, slicing, keyword arguments, assignments, and chained object expressions in the **same `.rs` file**.

> [!TIP]
> **Phases 4 & 5 Are Both Live (Milestone 1 Complete!):**
> - ✅ **Phase 4 (`spy-parser`)**: Lexes and parses mixed Rust + Python syntax into a full typed AST (`ProgramAst`) inspectable with `spy ast <file.rs>` and `spy tokens <file.rs>`.
> - ✅ **Phase 5 (`spy-codegen` + `SourceMap`)**: Lowers Python-style expressions (`pd.DataFrame({"A": [1, 2, 3]})`, `df["B"].max()`, `scores[::-1]`, `d["k"] = v`, typed `let root: f64 = math.sqrt(144.0);`) into single-GIL `SpyRuntime::session` Rust code with 1:1 line alignment and source-mapped diagnostics (`spy emit --source-map`).

---

## 1. 🌊 How the Phase 4 Parser Works

```mermaid
flowchart TD
    Src[".rs Source File"] --> Lex["Zero-Copy logos Lexer\nToken { kind, span }"]
    Lex --> Top["Top-Level Item Scanner\n(use python::, Rust use, fn, struct, enum, impl...)"]
    Top --> Scope["Lexical ScopeStack\nTracks Rust vs PythonModule vs PythonObject"]
    Scope --> Body["Function & Block Parser\nlet bindings, control flow, macros, PyExpr"]
    Body --> AST["ProgramAst\nitems, python_exprs, python_dicts, python_lists"]
    AST --> Inspect["spy ast / spy tokens\nHuman-Readable Tree + Spans"]
    AST --> Codegen["spy-codegen (Phase 5)\nSingle-GIL SpySession + SourceMap"]
    Codegen --> Emit["spy emit / --source-map\n1:1 Line-Aligned Rust"]
    Codegen --> Run["spy check / build / run\nNative Executable + Source-Mapped Errors"]
```

---

## 2. 🧠 How SPY Tells Rust and Python Apart

A key design challenge in SPY is avoiding **false positives on valid Rust code** (blocks, struct literals, arrays, lifetimes, closures) while recognizing **natural Python-style syntax**. SPY uses **lexical scope tracking** plus **context-aware lookahead**:

### A. Lexical Binding Tracking (`BindingKind`)

```mermaid
stateDiagram-v2
    [*] --> PythonModule: use python::pandas as pd
    PythonModule --> PythonObject: let df = pd.DataFrame(...)
    PythonObject --> PythonObject: let col = df['B'].max()
    PythonModule --> Rust: let pd = 42 (inner block or fn param shadows pd)
    [*] --> Rust: let total = 0 / let arr = [1, 2, 3]
```

1. `use python::pandas as pd;` registers `pd` as **`BindingKind::PythonModule`**.
2. `let df = pd.DataFrame(...);` sees a Python expression on the right-hand side and registers `df` as **`BindingKind::PythonObject`**.
3. Now `df["B"].max()`, `df.shape`, and `df["A"][0:2]` are automatically recognized as Python object expressions!
4. If a function parameter (`fn helper(math: i64)`) or inner `let math = 10;` shadows a Python module name, the scope marks it **`BindingKind::Rust`** so normal Rust operations on `math` are untouched.

### B. Python Dictionary vs Rust Block / Struct Literal

| Syntax | How SPY Classifies It | Reason |
| --- | --- | --- |
| `{"A": [1, 2, 3], "B": [4, 5, 6]}` | ✅ **`PyDictLiteral`** | Starts with a literal key (`"A"`, `1`, `true`, `-5`) followed by `:` |
| `pd.DataFrame({})` | ✅ **`PyDictLiteral`** (empty) | `{}` inside a Python call/dict/list context is always a Python dict |
| `{ let x = 1; x }` | 🦀 **Rust `Block`** | Does not start with `<literal>:` |
| `Point { x: 1, y: 2 }` | 🦀 **Rust Struct Literal** | Preceded by type name `Point` |

### C. Python List vs Rust Array

- Inside Python arguments, dictionary values, or nested lists (`np.array([10, 20, 30])`, `"A": [1, 2, 3]`), `[...]` parses as **`PyListLiteral`**.
- Outside Python contexts (`let arr: [i64; 3] = [1, 2, 3];`), Rust arrays remain untouched Rust!

### D. Phase 1–3 Bridge Calls vs Phase 4 Python Sugar (`PyExprStyle`)

SPY explicitly preserves backward compatibility with Phases 1–3:
- `math.call::<_, f64>("sqrt", (144.0,))?` or `math.module()?` → **`PyExprStyle::RuntimeBridgeApi`** (valid Rust, compiles & runs immediately!).
- `math.sqrt(144.0)` or `pd.DataFrame({"A": [1, 2, 3]})` → **`PyExprStyle::PythonSyntax`** (parsed into Phase 4 AST, flagged in `ast.phase4_syntax_nodes`).

---

## 3. ✨ Supported Phase 4 Python-Style Constructs

| Construct | Example | AST Node |
| --- | --- | --- |
| **Dictionary literal** | `{"A": [1, 2, 3], "meta": {"ok": true}}` | `PyExpr::Dict(PyDictLiteral)` |
| **List literal** | `[10, 20, 30]` | `PyExpr::List(PyListLiteral)` |
| **Method call** | `pd.DataFrame(...)`, `df["B"].max()` | `PyAccessOp::MethodCall` |
| **Direct call** | `callable_obj(1, 2)` | `PyAccessOp::Call` |
| **Attribute access** | `df.shape`, `math.pi` | `PyAccessOp::Attr` |
| **Subscript index** | `df["B"]`, `arr[0]`, `arr[-1]` | `PyAccessOp::Index` |
| **Python slice** | `df["A"][0:2]`, `arr[::-1]`, `arr[1::2]` | `PyAccessOp::Slice` |
| **Keyword arguments** | `json.dumps(summary, sort_keys=true, indent=2)` | `PyCallArg::Keyword` |
| **Item / attr assignment** | `dataset["bonus"] = [5, 15]`, `ns.count = 42` | `StmtAst::PythonAssign` |
| **Typed extraction** | `let root: f64 = math.sqrt(144.0);` | `LetStmtAst` + `__spy.extract` |
| **Python literals** | `None`, `True`/`true`, `False`/`false`, `-5`, `not x` | `PyExpr::NoneLit`, `Bool`, `Unary` |
| **Embedded Rust exprs** | `{"native_sum": calculate(100_000_000)}` | `PyExpr::RustExpr` |

---

## 4. 🧪 Live Walkthrough: `spy ast examples/mixed_syntax.rs`

Source ([`examples/mixed_syntax.rs`](../examples/mixed_syntax.rs)):

```rust
use python::pandas as pd;
use python::numpy as np;
use python::json;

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
    let first_two = df["A"][0:2];

    let array = np.array([10, 20, 30]);
    let avg = np.mean([10, 20, 30]);

    let summary = {
        "max": maximum,
        "avg": avg,
        "native_sum": calculate(100_000_000)
    };
    let encoded = json.dumps(summary, sort_keys=true, indent=2);
}
```

Run:

```bash
cargo run --offline -p spy-cli -- ast examples/mixed_syntax.rs
```

Output (parsed in `~2.91 ms`):

```text
ProgramAst (items=5, python_imports=3, python_exprs=8, dicts=2, lists=4, phase4_nodes=8)
  PythonImport @ 4:1: pandas as pd
  PythonImport @ 5:1: numpy as np
  PythonImport @ 6:1: json as json
  Function @ 9:1: fn calculate
    Let @ 10:5: mut total [Rust]
    Block(for) @ 12:5
      RustStmt @ 13:9: total += i;
    RustStmt @ 16:5: total
  Function @ 19:1: fn main
    Let @ 21:5: df [PythonObject]
      PyObjectExpr(PythonSyntax) @ 21:14
        PyIdent(PythonModule) @ 21:14: pd
        .MethodCall @ 21:16: DataFrame(1 args)
          PyDict @ 21:27 (2 entries)
            Entry @ 22:9:
              PyString @ 22:9: "A"
              PyList @ 22:14 (3 items) ...
    Let @ 27:5: maximum [PythonObject]
      PyObjectExpr(PythonSyntax) @ 27:19
        PyIdent(PythonVariable) @ 27:19: df
        .Index @ 27:21 -> PyString "B"
        .MethodCall @ 27:26: max(0 args)
    Let @ 28:5: shape [PythonObject]
      PyObjectExpr(PythonSyntax) @ 28:17 -> .Attr shape
    Let @ 29:5: first_two [PythonObject]
      PyObjectExpr(PythonSyntax) @ 29:21 -> .Index "A" -> .Slice start: 0, stop: 2
    Let @ 36:5: summary [PythonObject]
      PyDict @ 36:19 (3 entries)
        Entry "max" -> PyIdent(PythonVariable): maximum
        Entry "avg" -> PyIdent(PythonVariable): avg
        Entry "native_sum" -> RustExpr: calculate(100_000_000)
    Let @ 41:5: encoded [PythonObject]
      PyObjectExpr(PythonSyntax) @ 41:19 -> .MethodCall dumps(3 args: summary, KwArg sort_keys=true, KwArg indent=2)
```

---

## 5. 🚨 Rich Caret Syntax Diagnostics

When SPY encounters malformed Python or import syntax, `ParseError::format_diagnostic` prints the exact file, `line:column`, source line, and caret `^`:

```text
error: syntax error at 3:33: expected `:` after Python dictionary key
  --> bad.rs:3:33
   |
 3 |     let df = pd.DataFrame({"A" [1, 2]});
   |                                 ^
```

Other caught syntax errors include:
- Missing `:` or `,` or unclosed `{` in Python dictionaries
- Unclosed `[` in Python lists or empty subscript `obj[]`
- Positional argument placed after a keyword argument (`json.dumps(indent=2, 42)`)
- More than two `:` separators in a slice (`a[1:2:3:4]`)
- Malformed or empty `use python::{};` imports

---

## 6. 🧬 Phase 5 Code Generation, Typed Extraction & Source Maps

### A. Single-GIL Lowering & Borrow-Safe References (`SpyToPy`)

Every Phase 5 Python expression tree lowers into a **single** `spy_runtime::SpyRuntime::session(|__spy| { ... })` call, so nested dicts, lists, slices, chained method calls, and heterogeneous keyword arguments (`sort_keys=true, indent=2`) execute in **one** GIL acquisition.

All Rust variables and `SpyObject` bindings are passed through the borrow-safe `SpyToPy` trait (`__spy.val(&var)?`), meaning variables like `maximum`, `summary`, `String`, and `Vec<T>` are **never moved** when passed into Python!

### B. Automatic Python → Rust Conversions & Error Handling

| Written in SPY `.rs` | Generated Type | Error Behavior |
| --- | --- | --- |
| `let df = pd.DataFrame({...});` | `SpyObject` (`Display` + `Debug` + `IntoPyObject`) | Prints source-located error & exits (`unwrap_or_exit`) |
| `let root: f64 = math.sqrt(144.0);` | Native Rust `f64` (`BindingKind::Rust`) | Extracts inside same GIL; `unwrap_or_exit` on failure |
| `let middle: Vec<i64> = data["scores"][1:4];` | Native Rust `Vec<i64>` (`BindingKind::Rust`) | Extracts inside same GIL; `unwrap_or_exit` on failure |
| `let root: f64 = math.sqrt(144.0)?;` | Native Rust `f64` inside `-> SpyResult<()>` | Propagates `RuntimeError` via `?` |
| `let res: spy_runtime::SpyResult<f64> = math.sqrt(-1.0);` | `SpyResult<f64>` | Captures `Ok`/`Err` directly for `match` |

### C. Runnable Stdlib Showcase (`examples/mixed_app.rs`) & Source Maps

Try the zero-dependency Phase 5 mixed-syntax app live right now:

```bash
# Compile & execute mixed Rust + Python-style syntax
cargo run --offline -p spy-cli -- run examples/mixed_app.rs

# Inspect the generated single-GIL Rust source
cargo run --offline -p spy-cli -- emit examples/mixed_app.rs

# Inspect the 1:1 line-aligned source map table
cargo run --offline -p spy-cli -- emit --source-map examples/mixed_syntax.rs
```

When `rustc` or `Cargo` reports a compile error in a SPY file, `spy-compiler` automatically rewrites temporary `src/main.rs:line:col` paths back to your original `.rs` file path and attaches `lowered by SPY` notes showing the original Python construct!

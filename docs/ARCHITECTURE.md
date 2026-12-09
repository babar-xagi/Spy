# 🏛️ SPY Architecture (Phases 0–4)

SPY (**Super Python**) compiles `.rs` source files that mix native Rust with Python-style imports and expressions into native Rust/PyO3 executables.

---

## 🧩 Crate Responsibilities

| Crate | Component | Responsibility |
| --- | --- | --- |
| 💻 `spy-cli` | CLI Frontend | Provides `spy run`, `spy build`, `spy check`, `spy doctor`, `spy tokens`, `spy ast`, and `spy emit`. |
| ⚙️ `spy-compiler` | Compiler Orchestrator | Coordinates parsing, code generation, host/toolchain detection (`rustc`, `cargo`, C/C++, Linux/WSL2), fast-path Python priority discovery, and routes builds to direct `rustc` or a cached Cargo runner configured with `PYO3_PYTHON` and Unix `-Wl,-rpath`. |
| 🔍 `spy-parser` | Lexer & Phase 4 AST Parser | Zero-copy `logos` tokenizer with byte/line/column spans, `use python::...;` import parsing, recursive-descent mixed Rust/Python AST (`ProgramAst`), lexical binding scope tracking (`Rust` / `PythonModule` / `PythonObject`), Python dict `{...}` & list `[...]` literals, chained object access (`.attr`, `.method(...)`, `[key]`, `[start:stop:step]`, keyword arguments), and caret-highlighted syntax diagnostics. |
| 🧬 `spy-codegen` | Translator / Emitter | Translates `use python::...;` statements into lock-free `static spy_runtime::LazyPyModule` bindings with 1:1 line alignment, injects single-GIL `preload_lazy_or_exit`, and guards unlowered Phase 4 Python-style expressions with structured Phase 5 diagnostics. |
| 🐍 `spy-runtime` | Python & PyO3 Runtime | Discovers Python installations, verifies PyO3 compatibility (`Python.h`, `libpython`, shared linkage), embeds CPython via `pyo3 0.30.1`, and provides `SpyRuntime`, `SpySession`, `SpyObject`, `SpyResultExt`, `SpyCallable`, `SpyModule`, `PyOnceLock`-backed `LazyPyModule`, `py_dict!`/`py_list!` macros, and structured Python exception/import diagnostics. |

---

## 🔄 Compilation Pipeline

```text
📄 source (.rs)
      │
      ▼
🔍 spy-parser      (zero-copy lexing + Phase 4 mixed Rust/Python AST + scope tracking)
      │
      ├──► 🌳 `spy ast` / `spy tokens`   ──► inspect ProgramAst & source spans
      ▼
🧬 spy-codegen     (pure Rust passthrough OR `static LazyPyModule` + `preload_lazy_or_exit`)
      │
      ├──► 🦀 [pure Rust]      ──► direct `rustc` compilation
      └──► 🐍 [Python imports] ──► shared-cache Cargo runner + `spy-runtime` + `pyo3`
```

---

## 🧩 Phase 3 Runtime Object System & Fast Paths

- **`LazyPyModule` (`PyOnceLock<Py<PyModule>>`)**: Lock-free module caching on the hot path after single-GIL startup preload (`preload_lazy_or_exit`), while registering module names in SPY's cache registry on cold init.
- **`SpyCallable`**: Pre-bound Python function/method handles (`math.bind_fn("sqrt")`) that bypass repeated `getattr` lookups inside loops.
- **`SpySession<'py>` (`SpyRuntime::session`)**: Single-GIL batched execution scope with `?` conversion from both `PyErr` and `RuntimeError`.
- **`SpyObject` & `SpyResultExt`**: Ergonomic dict/list builders (`py_dict!`, `py_list!`), indexing (`at`, `at_as`, `set_item`, `del_item`), slicing (`slice(start, stop, step)`), multi-hop single-GIL `navigate(&[SpyPathStep])`, and fluent result chaining (`payload.at("metrics").at("mean").as_f64()?`).

---

## 🔍 Phase 4 Mixed Rust + Python AST Design

`spy-parser` recognizes native Rust syntax alongside Python-style expressions without breaking standard Rust constructs:

- **Scope-Driven Disambiguation**: Imported `use python::...;` aliases start as `BindingKind::PythonModule`. When a `let` binding is initialized from a Python-style expression (`let df = pd.DataFrame(...);`), it enters lexical scope as `BindingKind::PythonObject` so subsequent `df["B"].max()` and `df.shape` chains are parsed as `PyObjectExpr`, while Rust `let` shadowing restores `BindingKind::Rust`.
- **Context-Aware Literals**: `{ "A": [1, 2, 3] }` is recognized as a `PyDictLiteral` (distinct from Rust blocks and struct literals), `[1, 2, 3]` inside Python expressions parses as `PyListLiteral`, and Rust expressions (`calculate(100_000_000)`, `vec![...]`) embedded inside Python containers are preserved as `PyExpr::RustExpr`.
- **Phase 3 Compatibility**: Explicit Rust bridge API calls on `LazyPyModule` (`math.call::<_, f64>("sqrt", (144.0,))?`, `math.module()?`, `math.bind_fn("sqrt")?`) are classified as `PyExprStyle::RuntimeBridgeApi` so Phase 0–3 programs compile and execute cleanly while Phase 4 sugar expressions await Phase 5 code generation.

---

## 📦 Dependency Decoupling

- `spy-runtime` exposes an `embedded` Cargo feature (enabled by default for compiled SPY programs and runtime tests).
- `spy-compiler` and `spy-cli` depend on `spy-runtime` with `default-features = false` so the `spy` CLI binary stays lightweight and builds independently of `libpython`, while user programs referencing `use python::...;` automatically pull in `embedded` (`pyo3`) with the best host Python detected by `spy-runtime`.

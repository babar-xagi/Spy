# 🏛️ SPY Architecture (Phases 0–7)

SPY (**Super Python**) compiles `.rs` source files that mix native Rust with Python-style imports and expressions into native Rust/PyO3 executables.

---

## 🧩 Crate Responsibilities

| Crate | Component | Responsibility |
| --- | --- | --- |
| 💻 `spy-cli` | CLI Frontend | Provides `spy run`, `spy build`, `spy check`, `spy doctor`, `spy tokens`, `spy ast`, and `spy emit`. |
| ⚙️ `spy-compiler` | Compiler Orchestrator | Coordinates parsing, code generation, source-mapped `rustc`/`Cargo` stderr rewriting, host/toolchain detection (`rustc`, `cargo`, C/C++, Linux/WSL2), fast-path Python priority discovery, and routes builds to direct `rustc` or a cached Cargo runner configured with `PYO3_PYTHON` and Unix `-Wl,-rpath`. |
| 🔍 `spy-parser` | Lexer & Mixed AST Parser | Zero-copy `logos` tokenizer with byte/line/column spans, `use python::...;` import parsing, recursive-descent mixed Rust/Python AST (`ProgramAst`), lexical binding scope tracking (`Rust` / `PythonModule` / `PythonObject` including `SpyObject` function parameters), Python dict `{...}` & list `[...]` literals, chained object access (`.attr`, `.method(...)`, `[key]`, `[start:stop:step]` including `[::-1]`, keyword arguments), Python item/attr assignments, embedded Python expressions inside Rust statements/macros, and caret-highlighted syntax diagnostics. |
| 🧬 `spy-codegen` | Phase 5 Translator & Source Maps | Translates `use python::...;` statements into lock-free `static spy_runtime::LazyPyModule` bindings, injects single-GIL `preload_lazy_or_exit`, lowers Phase 4–5 mixed Python expressions/assignments into single-GIL `SpyRuntime::session` blocks with automatic typed extraction and 1:1 line alignment, and produces a [`SourceMap`](../crates/spy-codegen/src/sourcemap.rs) for `spy emit --source-map` and rewritten compiler diagnostics. |
| 🐍 `spy-runtime` | Python & PyO3 Runtime | Discovers Python installations, verifies PyO3 compatibility (`Python.h`, `libpython`, shared linkage), embeds CPython via `pyo3 0.30.1`, and provides `SpyRuntime`, `SpySession` builders/operators, borrow-safe `SpyToPy`, `unwrap_or_exit`, `SpyObject`, `SpyResultExt`, `SpyCallable`, `SpyModule`, `PyOnceLock`-backed `LazyPyModule`, `py_dict!`/`py_list!` macros, and structured Python exception/import diagnostics. |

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
🧬 spy-codegen     (pure Rust passthrough OR Phase 5 single-GIL `SpySession` + `LazyPyModule` + `SourceMap`)
      │
      ├──► 🗺️ `spy emit [--source-map]` ──► inspect lowered Rust & line/column source map
      ├──► 🦀 [pure Rust]               ──► direct `rustc` compilation
      └──► 🐍 [Python imports / syntax] ──► shared-cache Cargo runner + `spy-runtime` + `pyo3` + stderr source-map rewriter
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
- **Phase 3 Compatibility**: Explicit Rust bridge API calls on `LazyPyModule` (`math.call::<_, f64>("sqrt", (144.0,))?`, `math.module()?`, `math.bind_fn("sqrt")?`) and `SpyObject` (`.as_i64()`, `.to_vec()`, `.navigate(...)`) are classified as `PyExprStyle::RuntimeBridgeApi` so Phase 0–3 programs remain 100% compatible alongside Phase 5 mixed syntax.

---

## 🧬 Phase 5 Code Generator & Source Map Design

- **Single-GIL Expression Lowering**: Every Python expression tree (including nested dicts, lists, tuples, slices, chained method calls, and heterogeneous keyword arguments) lowers into a single `SpyRuntime::session(|__spy| { ... })` closure to minimize GIL transitions and intermediate allocations.
- **Borrow-Safe `SpyToPy` References**: Rust variables and `SpyObject` bindings are converted via `&T: SpyToPy`, so passing `summary`, `maximum`, `Vec<T>`, `String`, or `&SpyObject` into Python never moves or invalidates the Rust variable.
- **Automatic Typed Extraction & Error Modes**:
  - Unannotated `let df = pd.DataFrame(...);` binds `SpyObject` (`Display` + `Debug` + `IntoPyObject`), unwrapping runtime errors via `spy_runtime::unwrap_or_exit` with exact `<file>:<line>:<col>` and source snippet.
  - Typed `let root: f64 = math.sqrt(144.0);` or `let middle: Vec<i64> = data["scores"][1:4];` extracts directly inside the same GIL session and binds as native `BindingKind::Rust`.
  - Trailing `?` (`let root: f64 = math.sqrt(144.0)?;`) or `SpyResult<T>` type annotations (`let res: SpyResult<f64> = math.sqrt(-1.0);`) return `SpyResult<T>` directly without exiting.
- **1:1 Line Preservation & Source-Mapped Diagnostics**: Multi-line lowered spans preserve exact newline counts, and `SourceMap::rewrite_compiler_stderr` rewrites temporary `rustc`/`Cargo` paths back to original `.rs` file locations with lowering context notes.

---

## 🔁 Phase 6 Bidirectional Rust ↔ Python Interoperability

- **Full Two-Way Standard Collection & Primitive Coverage**: Borrow-safe `SpyToPy` (Rust → Python) paired with `FromPyObject` / `SpyObject` extraction (`SpyObject` itself implements `FromPyObject`, `IntoIterator`, and `TryFrom`, enabling `Vec<SpyObject>`, `HashMap<K, SpyObject>`, `Option<SpyObject>`, and `for item in <py_iterable>` loops).
- **Zero-Box Binary Buffers (`SpyBytes`) & Custom Structs (`impl_spy_record!`)**: `SpyBytes` maps directly to/from CPython `PyBytes`/`bytearray`; `impl_spy_record!` bridges Rust structs to Python `dict`s and object attributes (with per-field type mismatch diagnostics).
- **Compiler-Assisted Extraction**: Function return types (`FunctionAst::return_type`), `if`/`else` tail expressions, bare `PythonObject` typed re-bindings (`let n: i64 = py_var;`), and unannotated/typed tuple destructuring (`let (a, b) = pair;`) all lower cleanly inside a single GIL session.
- **Lock-Order-Safe Multi-Threaded Cache**: `import_module`, `LazyPyModule::bind`, and `clear_module_cache` enforce a strict `GIL -> MODULE_CACHE` lock hierarchy to prevent ABBA deadlocks across concurrent threads.

---

## 🌍 Phase 7 Python Ecosystem & Virtualenv Support

- **Rich Binary Operators & Multi-Axis Indexing**: `spy-parser` and `spy-codegen` lower Python binary operators (`+`, `-`, `*`, `/`, `%`, `&`, `|`, `^`, `==`, `!=`, `<`, `<=`, `>`, `>=`), unary `~`, and comma-separated multi-axis subscripts (`df.loc[0:2, "name"]`, `df.iloc[1, 2]`, `mat[:, 1]`, `df.loc[1, "score"] = 70`) using CPython `rich_compare` and `PyNumber_*` APIs so Pandas Series and NumPy arrays return live boolean masks and vectorized results.
- **Generic Scalar/Array Duck-Typing**: `extract_bound_with_context` automatically falls back to `.item()` (for NumPy/Pandas/PyTorch 0-d scalars like `numpy.int64` / `numpy.bool_`) and `.tolist()` (for 1D/2D `ndarray` and `pandas.Series`) without hardcoding library-specific wrappers.
- **Automatic Virtualenv Discovery & Baked `site-packages`**: `spy-runtime` discovers local `./.venv/pyvenv.cfg` (alongside `PYO3_PYTHON`, `VIRTUAL_ENV`, and `CONDA_PREFIX`), and `spy-compiler` bakes build-time venv `site-packages` into `configure_site_packages(&[...])` so standalone `spy build` binaries load third-party native extensions cleanly even without an activated shell.

---

## 📦 Dependency Decoupling

- `spy-runtime` exposes an `embedded` Cargo feature (enabled by default for compiled SPY programs and runtime tests).
- `spy-compiler` and `spy-cli` depend on `spy-runtime` with `default-features = false` so the `spy` CLI binary stays lightweight and builds independently of `libpython`, while user programs referencing `use python::...;` automatically pull in `embedded` (`pyo3`) with the best host Python detected by `spy-runtime`.

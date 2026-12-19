# 📚 SPY User Documentation & Cookbook

Welcome to the **SPY (Super Python)** user guide and cookbook! 🐍🦀

SPY lets you write **native Rust** and **embedded Python** together in a **single `.rs` file** — giving you Rust's native speed for hot loops and data processing alongside Python's massive library ecosystem.

> [!NOTE]
> **What works today (Phases 0–7):**
> - ✅ **Phases 0–3 (Runtime & Imports)**: Pure Rust `.rs` files, `use python::...;` imports with aliases/groups/caching, full `SpyObject` API, `py_dict!`/`py_list!`/`py_tuple!` macros, fluent `SpyResultExt` chaining, `SpyCallable`, `SpySession`, inline `eval_module_code`, and standalone executables with embedded `rpath`.
> - ✅ **Phases 4–5 (Mixed Syntax Parser, Codegen & Source Maps)**: Compiles and runs mixed Rust + Python-style syntax (`pd.DataFrame({"A": [1, 2, 3]})`, `df["B"].max()`, `scores[::-1]`, `d["k"] = v`) using single-GIL `SpySession` lowering, 1:1 line alignment, and `SourceMap` error rewriting (`spy ast`, `spy emit --source-map`).
> - ✅ **Phase 6 (Two-Way Rust ↔ Python Interop)**: Borrow-safe conversions for `i32`/`i64`, `f32`/`f64`, `bool`, `String`, `Vec<T>`, `HashMap`/`BTreeMap`, `HashSet`/`BTreeSet`, `Option<T>`, tuples & destructuring, `SpyBytes`, `SpyObject` collections, custom structs (`impl_spy_record!`), typed Rust function returns, `for ... in <py_iterable>`, and rich `ConversionError` diagnostics.
> - ✅ **Phase 7 (Python Ecosystem & Virtualenvs)**: Live-verified **Pandas `3.1.2` + NumPy `2.5.5`** + native C-extensions (`sqlite3`, `zlib`, `decimal`), Python binary operators (`+`, `-`, `*`, `/`, `>`, `<`, `&`, `|`, `~`) for boolean masks & column arithmetic, multi-axis `.loc`/`.iloc` indexing (`df.loc[0:2, "name"]`, `mat[:, 1]`), generic NumPy scalar/array extraction (`.item()`/`.tolist()`), automatic local `.venv` discovery, and baked `site-packages` for standalone binaries.
> - 🔜 **Phase 8 (Up Next)**: Two-way Rust/Python functions & callbacks (`df.apply(...)`).

---

## 🗺️ Learner's Roadmap

Follow the guides in order if you are new to SPY, or jump straight to the recipe you need:

```mermaid
flowchart LR
    A["1. Getting Started\nSetup + First App"] --> B["2. Python Imports\nuse python::..."]
    B --> C["3. Object System\nSpyObject + Macros"]
    C --> D["4. Performance\nGIL + SpySession"]
    D --> E["5. Mixed Syntax\nPhase 4-5 Parser + Codegen"]
    E --> F["6. Rust-Python Interop\nPhase 6 Types + Structs"]
    F --> G["7. Ecosystem & Venvs\nPhase 7 Pandas + NumPy"]
    G --> H["8. CLI Reference\nFlags + Env Vars"]
    H --> I["9. Architecture\nCompiler Internals"]
```

---

## 📖 Documentation Index

| Guide | Emoji | What You Will Learn |
| --- | :---: | --- |
| [**Getting Started**](GETTING_STARTED.md) | 🚀 | Prerequisites, `spy doctor --probe`, Python discovery, running pure Rust & Python-enabled `.rs` files, building standalone binaries, and fixing common setup errors. |
| [**Python Imports Guide**](PYTHON_IMPORTS.md) | 📦 | `use python::...;` syntax (`as` aliases, submodules, `{...}` groups), how `spy-codegen` lowers imports into `PyOnceLock`, calling functions/classes, inline Python modules, and `ImportError` diagnostics. |
| [**Object System Cookbook**](OBJECT_SYSTEM_COOKBOOK.md) | 🧩 | Step-by-step recipes for `SpyObject`, `py_dict!`, `py_list!`, attributes, indexing, Python slicing, `navigate`, `SpyResultExt` chaining, Rust ↔ Python conversions, and exception handling. |
| [**Performance & GIL Cookbook**](PERFORMANCE_COOKBOOK.md) | ⚡ | Understanding the GIL, choosing between `LazyPyModule`, `SpyCallable`, and `SpySession`, `SpyRuntime::detach`, verified benchmarks, and fast incremental build tips. |
| [**Mixed Syntax, Parser & Codegen Guide**](SYNTAX_AND_PARSER.md) | 🔍 | How Phases 4–5 parse and lower Python dicts, lists, slices (`[::-1]`), kwargs, assignments, and typed extractions into single-GIL Rust with source maps (`spy ast`, `spy emit --source-map`). |
| [**Rust ↔ Python Interop Cookbook**](INTEROP_COOKBOOK.md) | 🔁 | Phase 6 two-way conversion matrix (`Vec`, `HashMap`, `Option`, tuples, `SpyBytes`, `SpyObject` collections), `impl_spy_record!` structs, tuple unpacking, `for ... in <py_iterable>`, typed Rust returns, and `ConversionError`. |
| [**Python Ecosystem & Virtualenv Guide**](ECOSYSTEM_COMPATIBILITY.md) | 🌍 | Phase 7 live Pandas `3.1.2` & NumPy `2.5.5` guide, boolean masks, `.loc`/`.iloc`, `.venv` auto-activation, verified native C-extensions, and honest limitations/workarounds. |
| [**CLI & Environment Reference**](CLI_REFERENCE.md) | 💻 | Every `spy` subcommand (`run`, `build`, `check`, `doctor`, `tokens`, `ast`, `emit`), flags, environment variables, and troubleshooting table. |
| [**Architecture Overview**](ARCHITECTURE.md) | 🏛️ | Crate boundaries (`spy-cli`, `spy-compiler`, `spy-parser`, `spy-codegen`, `spy-runtime`), compilation pipeline, and dependency decoupling. |

---

## 🧪 Runnable Examples in This Repo

| Example File | Phase | Command to Try |
| --- | :---: | --- |
| [`examples/hello.rs`](../examples/hello.rs) | Phase 0 | `cargo run --offline -p spy-cli -- run examples/hello.rs -- --phase 0` |
| [`examples/python_imports.rs`](../examples/python_imports.rs) | Phases 1–2 | `cargo run --offline -p spy-cli -- run examples/python_imports.rs` |
| [`examples/python_objects.rs`](../examples/python_objects.rs) | Phase 3 | `cargo run --offline -p spy-cli -- run examples/python_objects.rs` |
| [`examples/mixed_app.rs`](../examples/mixed_app.rs) | Phase 5 | `cargo run --offline -p spy-cli -- run examples/mixed_app.rs` |
| [`examples/rust_python_interop.rs`](../examples/rust_python_interop.rs) | Phase 6 | `cargo run --offline -p spy-cli -- run examples/rust_python_interop.rs` |
| [`examples/pandas_numpy.rs`](../examples/pandas_numpy.rs) | Phase 7 | `cargo run --offline -p spy-cli -- run examples/pandas_numpy.rs` |
| [`examples/mixed_syntax.rs`](../examples/mixed_syntax.rs) | Phases 4–7 | `cargo run --offline -p spy-cli -- run examples/mixed_syntax.rs` |

Also see [`benchmark/benchmark.md`](../benchmark/benchmark.md) for detailed charts comparing SPY against CPython 3.15.2.

# 📚 SPY User Documentation & Cookbook

Welcome to the **SPY (Super Python)** user guide and cookbook! 🐍🦀

SPY lets you write **native Rust** and **embedded Python** together in a **single `.rs` file** — giving you Rust's native speed for hot loops and data processing alongside Python's massive library ecosystem.

> [!NOTE]
> **What works today (Release `spy-0.03`, Phases 0–4):**
> - ✅ **Phases 0–3 (Compile & Run Today)**: Pure Rust `.rs` files, `use python::...;` imports with aliases/groups/caching, full `SpyObject` API, `py_dict!`/`py_list!` macros, fluent `SpyResultExt` chaining, `SpyCallable`, `SpySession`, inline `eval_module_code`, and standalone executables with embedded `rpath`.
> - ✅ **Phase 4 (Parse & Inspect AST Today)**: Full mixed Rust + Python-style syntax parser (`pd.DataFrame({"A": [1, 2, 3]})`, `df["B"].max()`, `df["A"][0:2]`, keyword arguments) via `spy ast` and `spy tokens`.
> - 🔜 **Phase 5 (Up Next)**: Automatic Rust code generation for Phase 4 Python-style sugar expressions.

---

## 🗺️ Learner's Roadmap

Follow the guides in order if you are new to SPY, or jump straight to the recipe you need:

```mermaid
flowchart LR
    A["1. Getting Started\nSetup + First App"] --> B["2. Python Imports\nuse python::..."]
    B --> C["3. Object System\nSpyObject + Macros"]
    C --> D["4. Performance\nGIL + SpySession"]
    D --> E["5. Mixed Syntax\nPhase 4 AST Parser"]
    E --> F["6. CLI Reference\nFlags + Env Vars"]
    F --> G["7. Architecture\nCompiler Internals"]
```

---

## 📖 Documentation Index

| Guide | Emoji | What You Will Learn |
| --- | :---: | --- |
| [**Getting Started**](GETTING_STARTED.md) | 🚀 | Prerequisites, `spy doctor --probe`, Python discovery, running pure Rust & Python-enabled `.rs` files, building standalone binaries, and fixing common setup errors. |
| [**Python Imports Guide**](PYTHON_IMPORTS.md) | 📦 | `use python::...;` syntax (`as` aliases, submodules, `{...}` groups), how `spy-codegen` lowers imports into `PyOnceLock`, calling functions/classes, inline Python modules, and `ImportError` diagnostics. |
| [**Object System Cookbook**](OBJECT_SYSTEM_COOKBOOK.md) | 🧩 | Step-by-step recipes for `SpyObject`, `py_dict!`, `py_list!`, attributes, indexing, Python slicing, `navigate`, `SpyResultExt` chaining, Rust ↔ Python conversions, and exception handling. |
| [**Performance & GIL Cookbook**](PERFORMANCE_COOKBOOK.md) | ⚡ | Understanding the GIL, choosing between `LazyPyModule`, `SpyCallable`, and `SpySession`, `SpyRuntime::detach`, verified benchmarks, and fast incremental build tips. |
| [**Mixed Syntax & Parser Guide**](SYNTAX_AND_PARSER.md) | 🔍 | How the Phase 4 custom parser recognizes Python dicts, lists, slices, kwargs, and chained object access inside `.rs` files, lexical scope tracking, `spy ast`, and caret diagnostics. |
| [**CLI & Environment Reference**](CLI_REFERENCE.md) | 💻 | Every `spy` subcommand (`run`, `build`, `check`, `doctor`, `tokens`, `ast`, `emit`), flags, environment variables, and troubleshooting table. |
| [**Architecture Overview**](ARCHITECTURE.md) | 🏛️ | Crate boundaries (`spy-cli`, `spy-compiler`, `spy-parser`, `spy-codegen`, `spy-runtime`), compilation pipeline, and dependency decoupling. |

---

## 🧪 Runnable Examples in This Repo

| Example File | Phase | Command to Try |
| --- | :---: | --- |
| [`examples/hello.rs`](../examples/hello.rs) | Phase 0 | `cargo run --offline -p spy-cli -- run examples/hello.rs -- --phase 0` |
| [`examples/python_imports.rs`](../examples/python_imports.rs) | Phases 1–2 | `cargo run --offline -p spy-cli -- run examples/python_imports.rs` |
| [`examples/python_objects.rs`](../examples/python_objects.rs) | Phase 3 | `cargo run --offline -p spy-cli -- run examples/python_objects.rs` |
| [`examples/mixed_syntax.rs`](../examples/mixed_syntax.rs) | Phase 4 | `cargo run --offline -p spy-cli -- ast examples/mixed_syntax.rs` |

Also see [`benchmark/benchmark.md`](../benchmark/benchmark.md) for detailed charts comparing SPY against CPython 3.15.2.

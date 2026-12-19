# 🐍🦀 SPY — Super Python

**One `.rs` file. Two ecosystems. One native application.**

SPY (**Super Python**) is a Rust-based compiler frontend and runtime toolchain that brings Python libraries and Python-style syntax directly inside `.rs` source files alongside native Rust performance.

---

## ✅ Implementation Status

| Phase | Milestone | Status | Highlights |
| --- | --- | --- | --- |
| **Phase 0** | 🛠️ Project Foundation | ✅ Done | Workspace (`spy-cli`, `spy-compiler`, `spy-parser`, `spy-runtime`, `spy-codegen`), Linux/WSL2 & Rust/C/C++ toolchain detection, PyO3 compatibility checks, pure Rust `.rs` execution |
| **Phase 1** | 🐍 Python Runtime Integration | ✅ Done | Embedded CPython via `pyo3` (`0.30.1`), `SpyRuntime` lifecycle & GIL attach/detach, module imports, function/method calls, class instantiation, rich Python tracebacks |
| **Phase 2** | 📦 Python Import Syntax | ✅ Done | `use python::...;` syntax (`as` aliases, nested paths, `{...}` groups), module caching, actionable `ImportError` hints, auto `PYO3_PYTHON` & Unix `rpath` |
| **Phase 3** | 🧩 Python Object System & Optimizations | ✅ Done | Full `SpyObject` API (attributes, indexing, slicing, `navigate`, conversions), `SpyResultExt` fluent chaining, `py_dict!`/`py_list!` macros, lock-free `PyOnceLock` `LazyPyModule`, `SpyCallable`, `SpySession` |
| **Phase 4** | 🔍 Custom SPY Parser (Mixed AST) | ✅ Done | Zero-copy `logos` lexer, recursive-descent mixed Rust/Python AST (`ProgramAst`), lexical scope tracking (`PythonModule` / `PythonObject` / `Rust`), Python dict `{...}` & list `[...]` literals, chained object/slice/kwarg expressions, item/attr assignment, caret syntax diagnostics, `spy ast` CLI |
| **Phase 5** | 🧬 SPY Code Generator & Source Maps | ✅ Done | Translates full mixed Rust/Python AST into single-GIL `SpySession` Rust code, borrow-safe `SpyToPy` references, heterogeneous kwargs, `[::-1]` slices, item/attr mutation, typed `let x: T = ...` extraction, `?` / `SpyResult<T>` / source-located `unwrap_or_exit`, 1:1 line alignment, `SourceMap` stderr rewriting, and `spy emit --source-map` |
| **Phase 6** | 🔁 Rust ↔ Python Interoperability | ✅ Done | Two-way conversions (`i32`/`i64`, `f32`/`f64`, `bool`, `String`, `Vec<T>`, `HashMap`/`BTreeMap`, `HashSet`/`BTreeSet`, `Option<T>`, tuples, `SpyBytes`, `SpyObject`), `impl_spy_record!` custom structs, tuple destructuring, typed Rust function returns, `for ... in <py_iterable>`, `py_tuple!`, `ConversionError` diagnostics, lock-order-safe multi-threaded GIL/cache |
| **Phase 7** | 🌍 Python Ecosystem Compatibility | ✅ Done | Live-tested real **Pandas `3.1.2` + NumPy `2.5.5`** + native C-extensions (`sqlite3`, `zlib`, `decimal`), Python binary ops (`+`, `-`, `*`, `/`, `>`, `<`, `>=`, `<=`, `==`, `!=`, `&`, `|`, `~`) via CPython `rich_compare`, multi-axis `.loc[0:2, "name"]` / `.iloc[1, 2]` / `mat[:, 1]` indexing & assignment, generic NumPy `.item()`/`.tolist()` scalar/array extraction, auto local `.venv` detection, and baked venv `site-packages` for standalone binaries |
| **Phase 8** | 🔀 Two-Way Functions & Callbacks | 🔜 Next | Expose Rust functions & closures to Python (`df.apply(...)` callbacks), `*args`/`**kwargs` forwarding, and bi-directional exception propagation |

See [docs/README.md](docs/README.md) for the full user cookbook & learner guide, [roadmap.md](roadmap.md) for the complete 13-phase plan, and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for compiler internals.

---

## 📚 User Documentation & Cookbook

New to SPY? Start with the learner cookbook inside [`docs/`](docs/README.md):

- 🚀 [**Getting Started**](docs/GETTING_STARTED.md) — Setup, `spy doctor --probe`, first pure Rust & Python programs, standalone builds
- 📦 [**Python Imports Guide**](docs/PYTHON_IMPORTS.md) — `use python::...;` forms, `spy emit` lowering, `PyOnceLock` caching, inline `eval_module_code`
- 🧩 [**Object System Cookbook**](docs/OBJECT_SYSTEM_COOKBOOK.md) — `SpyObject`, `py_dict!`, `py_list!`, slicing, `navigate`, fluent `SpyResultExt` chaining, exceptions
- ⚡ [**Performance & GIL Cookbook**](docs/PERFORMANCE_COOKBOOK.md) — `LazyPyModule` vs `SpyCallable` vs `SpySession`, `detach`, verified speedups
- 🔍 [**Mixed Syntax, Parser & Codegen Guide**](docs/SYNTAX_AND_PARSER.md) — Phases 4–5 mixed Rust/Python AST, single-GIL codegen, typed extraction, `spy ast`, `spy emit --source-map`
- 🔁 [**Rust ↔ Python Interop Cookbook**](docs/INTEROP_COOKBOOK.md) — Phase 6 complete type conversion matrix, `SpyBytes`, `impl_spy_record!` structs, tuple unpacking, `for ... in <py_iterable>`, typed fn returns
- 🌍 [**Python Ecosystem & Virtualenv Guide**](docs/ECOSYSTEM_COMPATIBILITY.md) — Phase 7 live Pandas `3.1.2` + NumPy `2.5.5` guide, boolean masks, `.loc`/`.iloc`, `.venv` auto-activation, and verified compatibility matrix
- 💻 [**CLI & Environment Reference**](docs/CLI_REFERENCE.md) — Every command, flag, env var, and troubleshooting table

---

## 📊 Benchmark Highlights (SPY vs CPython 3.15)

Measured on Linux WSL2 (`rustc 1.100.1`, `Python 3.15.2`, `pyo3 0.30.1`) — full report & charts in [benchmark/benchmark.md](benchmark/benchmark.md):

| Workload | SPY (Median) | CPython 3.15 (Median) | Result |
| --- | ---: | ---: | ---: |
| ⚡ Startup (pure Rust) | `2.29 ms` | `21.17 ms` | **9.26x faster** |
| 🧮 Prime Count (`< 150,000`) | `29.50 ms` | `149.74 ms` | **5.08x faster** |
| 🚀 Mixed (`200k` Collatz + `json.dumps`) | `64.65 ms` | `1,645.70 ms` | **25.46x faster** |
| 🧩 `10k` Nested Dicts (`SpyRuntime::session`) | `26.39 ms` | `36.31 ms` | **1.38x faster** |
| 🔗 `100k` `math.sqrt` (`with_gil` batched) | `26.24 ms` | `27.43 ms` | **1.05x faster** |
| 🔍 Phase 4 Parser (`spy ast mixed_syntax.rs`) | `2.91 ms` | — | **Zero-copy AST parse** |
| 🏗️ Warm `spy check` / `build --release` (Python) | `204.9 ms` / `456.3 ms` | — | **`607.5 KiB` binary** |

---

## 🗂️ Workspace Layout

```text
Spy/
├── Cargo.toml
├── Cargo.lock
├── crates/
│   ├── spy-cli/        # 💻 `spy` CLI binary (run, build, check, doctor, tokens, ast, emit)
│   ├── spy-compiler/   # ⚙️ Toolchain detection & rustc/Cargo orchestration
│   ├── spy-parser/     # 🔍 Zero-copy `logos` lexer & Phase 4 mixed Rust/Python AST parser
│   ├── spy-codegen/    # 🧬 Phase 5 AST-to-Rust single-GIL lowering, `LazyPyModule`, & `SourceMap`
│   └── spy-runtime/    # 🐍 Embedded CPython + PyO3 runtime (`SpyObject`, `SpyCallable`, `SpySession`, `SpyToPy`, `py_dict!`)
├── benchmark/
│   ├── benchmark.md    # 📈 Performance, memory, build & chart report
│   ├── run_benchmarks.py
│   └── cases/          # 🧪 Paired CPython & SPY benchmark sources
├── docs/
│   ├── README.md                 # 📚 User documentation & cookbook index
│   ├── GETTING_STARTED.md        # 🚀 Setup, doctor, & first programs
│   ├── PYTHON_IMPORTS.md         # 📦 `use python::...` syntax & lowering
│   ├── OBJECT_SYSTEM_COOKBOOK.md # 🧩 Phase 3 `SpyObject`, macros, & exceptions
│   ├── PERFORMANCE_COOKBOOK.md   # ⚡ GIL batching, `SpyCallable`, & `SpySession`
│   ├── SYNTAX_AND_PARSER.md      # 🔍 Phases 4–5 mixed Rust/Python AST, codegen, & source maps
│   ├── INTEROP_COOKBOOK.md       # 🔁 Phase 6 two-way Rust <-> Python data interop & structs
│   ├── ECOSYSTEM_COMPATIBILITY.md # 🌍 Phase 7 Pandas/NumPy live compatibility, venvs, & workarounds
│   ├── CLI_REFERENCE.md          # 💻 All `spy` CLI commands & env vars
│   └── ARCHITECTURE.md           # 🏛️ Pipeline & crate design
├── examples/
│   ├── hello.rs          # 👋 Phase 0 pure Rust example
│   ├── python_imports.rs # 🐍 Phases 1–2 Python imports + native Rust
│   ├── python_objects.rs # 🧩 Phase 3 Python object system (`py_dict!`, chaining, slicing, exceptions)
│   ├── mixed_syntax.rs        # 🔍 Phases 4–5 Pandas + NumPy + JSON + Rust showcase (`spy ast` / `spy check`)
│   ├── mixed_app.rs           # 🧬 Phase 5 runnable stdlib mixed Rust + Python-style syntax app (`spy run`)
│   ├── rust_python_interop.rs # 🔁 Phase 6 two-way Rust <-> Python interop, structs, bytes, & loops (`spy run`)
│   └── pandas_numpy.rs        # 🐼 Phase 7 live Pandas + NumPy boolean masks, .loc/.iloc, groupby, CSV (`spy run`)
└── roadmap.md            # 🗺️ Full development roadmap
```

---

## 🚀 Quick Start

Ensure Rust (`~/.cargo/bin`) and Python (`~/.local/bin`) are on `PATH`:

```bash
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
```

### 🩺 Inspect Environment & PyO3 Readiness
```bash
cargo run --offline -p spy-cli -- doctor --probe
```

### ▶️ Run Examples (Phases 0–5)
```bash
# Phase 0 — pure Rust
cargo run --offline -p spy-cli -- run examples/hello.rs -- --phase 0

# Phases 1–2 — Python imports + native Rust
cargo run --offline -p spy-cli -- run examples/python_imports.rs

# Phase 3 — Python object system (`py_dict!`, fluent chaining, slicing, exceptions)
cargo run --offline -p spy-cli -- run examples/python_objects.rs

# Phase 5 — True mixed Rust + Python-style syntax (dicts, lists, slices, kwargs, typed extraction)
cargo run --offline -p spy-cli -- run examples/mixed_app.rs

# Phase 6 — Two-way Rust <-> Python interop (Vec, HashMap, Option, tuples, SpyBytes, custom structs, for-in)
cargo run --offline -p spy-cli -- run examples/rust_python_interop.rs

# Phase 7 — Live Pandas & NumPy (requires `.venv` with `uv pip install numpy pandas`)
cargo run --offline -p spy-cli -- run examples/mixed_syntax.rs
cargo run --offline -p spy-cli -- run examples/pandas_numpy.rs
```

### 🔍 Inspect Mixed AST, Generated Rust, & Source Maps (Phases 4–5)
```bash
# Parse, inspect source map, and type-check Pandas/NumPy/JSON mixed syntax
cargo run --offline -p spy-cli -- ast examples/mixed_syntax.rs
cargo run --offline -p spy-cli -- emit --source-map examples/mixed_syntax.rs
cargo run --offline -p spy-cli -- check examples/mixed_syntax.rs
```

### 🛠️ Check, Emit, & Build Standalone Binaries
```bash
cargo run --offline -p spy-cli -- emit examples/mixed_app.rs
cargo run --offline -p spy-cli -- check examples/mixed_app.rs
cargo run --offline -p spy-cli -- build examples/mixed_app.rs --release -o ./mixed_app
./mixed_app
```

### 🧪 Run Tests, Clippy, & Benchmarks
```bash
cargo test --offline --workspace
cargo clippy --offline --workspace --all-targets -- -D warnings
python3.15 benchmark/run_benchmarks.py
```

---

## 📄 License

MIT — see [LICENSE](LICENSE).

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
| **Phase 4** | 🔍 Custom SPY Parser (Mixed AST) | ✅ Done | Zero-copy `logos` lexer, recursive-descent mixed Rust/Python AST (`ProgramAst`), lexical scope tracking (`PythonModule` / `PythonObject` / `Rust`), Python dict `{...}` & list `[...]` literals, chained object/slice/kwarg expressions, caret syntax diagnostics, `spy ast` CLI |
| **Phase 5** | 🧬 SPY Code Generator | 🔜 Next | Lower Phase 4 Python dict/list/object AST expressions directly into `spy_runtime` Rust code & source maps |

See [docs/README.md](docs/README.md) for the full user cookbook & learner guide, [roadmap.md](roadmap.md) for the complete 13-phase plan, and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for compiler internals.

---

## 📚 User Documentation & Cookbook

New to SPY? Start with the learner cookbook inside [`docs/`](docs/README.md):

- 🚀 [**Getting Started**](docs/GETTING_STARTED.md) — Setup, `spy doctor --probe`, first pure Rust & Python programs, standalone builds
- 📦 [**Python Imports Guide**](docs/PYTHON_IMPORTS.md) — `use python::...;` forms, `spy emit` lowering, `PyOnceLock` caching, inline `eval_module_code`
- 🧩 [**Object System Cookbook**](docs/OBJECT_SYSTEM_COOKBOOK.md) — `SpyObject`, `py_dict!`, `py_list!`, slicing, `navigate`, fluent `SpyResultExt` chaining, exceptions
- ⚡ [**Performance & GIL Cookbook**](docs/PERFORMANCE_COOKBOOK.md) — `LazyPyModule` vs `SpyCallable` vs `SpySession`, `detach`, verified speedups
- 🔍 [**Mixed Syntax & Parser Guide**](docs/SYNTAX_AND_PARSER.md) — Phase 4 mixed Rust/Python AST, scope tracking, `spy ast`, caret syntax errors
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
│   ├── spy-codegen/    # 🧬 Static `LazyPyModule` lowering & Phase 5 syntax guard
│   └── spy-runtime/    # 🐍 Embedded CPython + PyO3 runtime (`SpyObject`, `SpyCallable`, `SpySession`, `py_dict!`)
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
│   ├── SYNTAX_AND_PARSER.md      # 🔍 Phase 4 mixed Rust/Python AST parser
│   ├── CLI_REFERENCE.md          # 💻 All `spy` CLI commands & env vars
│   └── ARCHITECTURE.md           # 🏛️ Pipeline & crate design
├── examples/
│   ├── hello.rs          # 👋 Phase 0 pure Rust example
│   ├── python_imports.rs # 🐍 Phases 1–2 Python imports + native Rust
│   ├── python_objects.rs # 🧩 Phase 3 Python object system (`py_dict!`, chaining, slicing, exceptions)
│   └── mixed_syntax.rs   # 🔍 Phase 4 mixed Rust + Python AST showcase (`spy ast`)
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

### ▶️ Run Examples (Phases 0–3)
```bash
# Phase 0 — pure Rust
cargo run --offline -p spy-cli -- run examples/hello.rs -- --phase 0

# Phases 1–2 — Python imports + native Rust
cargo run --offline -p spy-cli -- run examples/python_imports.rs

# Phase 3 — Python object system (`py_dict!`, fluent chaining, slicing, exceptions)
cargo run --offline -p spy-cli -- run examples/python_objects.rs
```

### 🔍 Inspect Phase 4 Mixed Rust + Python AST
```bash
# Parse Pandas/NumPy/JSON Python dict, list, slice, and kwarg syntax alongside Rust
cargo run --offline -p spy-cli -- ast examples/mixed_syntax.rs
cargo run --offline -p spy-cli -- tokens examples/mixed_syntax.rs
```

### 🛠️ Check, Emit, & Build Standalone Binaries
```bash
cargo run --offline -p spy-cli -- emit examples/python_objects.rs
cargo run --offline -p spy-cli -- check examples/python_objects.rs
cargo run --offline -p spy-cli -- build examples/python_objects.rs --release -o ./python_objects
./python_objects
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

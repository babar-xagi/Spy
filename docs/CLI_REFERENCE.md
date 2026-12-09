# 💻 SPY CLI & Environment Reference

Complete command-line reference for the `spy` binary (`crates/spy-cli`) and every environment variable SPY respects.

> [!TIP]
> You can invoke `spy` either via `cargo run --offline -p spy-cli -- <command>` during development, or build a release CLI binary once:
> ```bash
> cargo build --offline --release -p spy-cli
> ./target/release/spy --help
> ```

---

## 1. 📋 Subcommand Quick Matrix

| Command | Purpose | Invokes `rustc`/`Cargo`? |
| --- | --- | :---: |
| `spy run` | Compile and immediately execute a `.rs` SPY file | ✅ Yes |
| `spy build` | Compile a `.rs` SPY file into a standalone native binary | ✅ Yes |
| `spy check` | Parse, lower, and type-check without producing a binary | ✅ Yes |
| `spy doctor` | Inspect OS/WSL2, Rust, C/C++, Python, and PyO3 readiness | Optional (`--probe`) |
| `spy ast` | Parse and pretty-print the Phase 4 mixed Rust/Python AST | ❌ No (`~2.9 ms`) |
| `spy tokens` | Print zero-copy tokens, spans, and AST summary counts | ❌ No |
| `spy emit` | Print lowered Rust source (or `--source-map` table) without compiling | ❌ No |

---

## 2. 🛠️ Detailed Subcommand Reference

### ▶️ `spy run`
Compiles a `.rs` file into a temporary directory, runs it, forwards trailing arguments, and returns its exit code.

```bash
spy run <FILE> [--release] [--edition <EDITION>] [-- <ARGS>...]
```

| Flag | Description |
| --- | --- |
| `--release` | Enable LLVM release optimizations (`-C opt-level=3` / Cargo `--release`) |
| `--edition <EDITION>` | Rust edition (default: `2024`) |
| `-- <ARGS>...` | Forward all following arguments to the compiled program |

**Examples:**
```bash
spy run examples/hello.rs -- --phase 0
spy run examples/python_objects.rs --release
spy run examples/mixed_app.rs
```

---

### 📦 `spy build`
Compiles a `.rs` file into a standalone executable (embedding `-Wl,-rpath` on Linux/WSL2 when Python is linked).

```bash
spy build <FILE> [--release] [-o|--output <PATH>] [--edition <EDITION>] [--emit-rust]
```

| Flag | Description |
| --- | --- |
| `--release` | Build optimized release binary (`~608 KiB` for Python-linked binaries) |
| `-o, --output <PATH>` | Output executable path (defaults to `./<file_stem>`) |
| `--edition <EDITION>` | Rust edition (default: `2024`) |
| `--emit-rust` | Print the generated Rust source to stdout before compiling |

**Examples:**
```bash
spy build examples/python_objects.rs --release -o ./python_objects
spy build examples/python_imports.rs --emit-rust -o ./py_imports_dbg
```

---

### ✅ `spy check`
Fast syntax and Rust type-checking without writing output executables.

```bash
spy check <FILE> [--edition <EDITION>]
```

**Examples:**
```bash
spy check examples/python_objects.rs
# Output: ok: `examples/python_objects.rs` passed SPY check (2 Python import(s))

spy check examples/mixed_syntax.rs
# Output: ok: `examples/mixed_syntax.rs` passed SPY check (3 Python import(s), 8 lowered Python expr(s))
```

---

### 🩺 `spy doctor`
Inspects your platform (OS/Arch/WSL2), Rust toolchain (`rustc`, `cargo`, `rustup`), native C/C++ compilers, and all discovered Python installations with PyO3 compatibility diagnostics.

```bash
spy doctor [--probe]
```

| Flag | Description |
| --- | --- |
| `--probe` | Compiles and executes a live CPython C-API embedding binary via `gcc`/`clang` to verify end-to-end linking |

---

### 🌳 `spy ast`
Parses a `.rs` file with the Phase 4 custom SPY parser and prints the structured `ProgramAst` (top-level items, functions, `let` binding kinds, Python dicts/lists/slices/kwargs, and `line:col` spans).

```bash
spy ast <FILE>
```

**Example:**
```bash
spy ast examples/mixed_syntax.rs
```

---

### 🔤 `spy tokens`
Displays zero-copy lexed token kinds, `line:col` locations, exact source lexemes, and detected Python imports.

```bash
spy tokens <FILE>
```

---

### 🧬 `spy emit`
Prints the exact lowered Rust source that `spy-codegen` feeds to `rustc`/`Cargo` (with 1:1 line-number preservation), or prints the Phase 5 source map table with `--source-map`.

```bash
spy emit <FILE> [--source-map]
```

| Flag | Description |
| --- | --- |
| `--source-map` | Print the `SourceMap` table mapping generated Rust `line:col` ranges back to original SPY `.rs` locations |

**Examples:**
```bash
spy emit examples/mixed_app.rs
spy emit --source-map examples/mixed_syntax.rs
```

---

## 3. 🌍 Environment Variables

| Variable | Effect |
| --- | --- |
| `PYO3_PYTHON` | Highest-priority override pointing directly to a Python executable (e.g. `/path/to/venv/bin/python`). Also activates fast-path discovery. |
| `VIRTUAL_ENV` | Automatically checked right after `PYO3_PYTHON` (`$VIRTUAL_ENV/bin/python3`). |
| `CONDA_PREFIX` | Automatically checked after `VIRTUAL_ENV` (`$CONDA_PREFIX/bin/python3`). |
| `PYO3_USE_ABI3_FORWARD_COMPATIBILITY` | Set automatically to `1` by `spy-compiler` when using prerelease/newer CPython (e.g. `3.16+`) with PyO3 `0.30`. |
| `SPY_TARGET_DIR` | Overrides Cargo's shared incremental target cache directory (default: `$XDG_CACHE_HOME/spy/target` or `~/.cache/spy/target`). |
| `SPY_RUNTIME_PATH` | Explicitly points `spy-compiler` to the `crates/spy-runtime` crate directory when invoking `spy` outside the repository tree. |
| `XDG_CACHE_HOME` | Base cache directory used for default `spy/target` cache. |
| `XDG_DATA_HOME` | Used when scanning `uv`-managed Python installations (`$XDG_DATA_HOME/uv/python`). |
| `CARGO_HOME` | Searched alongside `PATH` and `~/.cargo/bin` for `rustc`, `cargo`, and `rustup`. |

---

## 4. 🔧 Troubleshooting Cookbook

| Symptom / Error | Likely Cause | Fix |
| --- | --- | --- |
| `no PyO3-compatible Python environment available` | Only system Python without `libpython3.x.so` in `LIBDIR` was found | Install `uv python install 3.15` (and add `~/.local/bin` to `PATH`) or `sudo apt install python3-dev` |
| `failed to import Python module 'pandas'` | Package is not installed in the Python selected by SPY | Activate your virtualenv (`VIRTUAL_ENV`) or run `PYO3_PYTHON=/path/to/venv/bin/python spy run ...` |
| `spy runtime error at app.rs:21:14 (...)` | A Python exception was raised in a Phase 5 expression without `?` / `SpyResult` | Inspect the exact file/line/snippet and Python traceback, or capture with `let res: spy_runtime::SpyResult<T> = ...;` or `?` |
| `rustc`/`Cargo` error inside a lowered Python expression | Type mismatch or borrow error interacting with generated Rust | SPY automatically rewrites temporary `src/main.rs` paths to your original `.rs` file with `lowered by SPY` notes; run `spy emit --source-map <file.rs>` to inspect exact mappings |
| `cannot move out of static item` on an imported Python module | Moving a `LazyPyModule` by value (`let _ = math;`) instead of borrowing | Borrow `&math` or call methods (`math.name()`, `math.call(...)`) |
| `error: no matching package named ...` in `--offline` mode | Local `~/.cargo/registry` cache hasn't been populated yet | Run `cargo fetch --locked` once with internet access |

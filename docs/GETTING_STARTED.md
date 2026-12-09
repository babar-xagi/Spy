# 🚀 Getting Started with SPY

This guide takes you from zero to compiling, running, and inspecting your first mixed Rust + Python programs with SPY.

---

## 1. ✅ Prerequisites

SPY currently targets **Linux and Windows WSL2 (Ubuntu)** and needs three toolchains:

| Tool | Required For | Recommended Setup |
| --- | --- | --- |
| 🦀 **Rust (`rustc` 1.85+ & `cargo`)** | Compiling SPY itself and user `.rs` files | Install via `rustup` (`~/.cargo/bin` on `PATH`) |
| 🛠️ **C Compiler (`gcc` or `clang`)** | Linking native binaries & `spy doctor --probe` | `sudo apt install build-essential` |
| 🐍 **CPython 3.8–3.16 (shared `libpython`)** | Embedding Python via PyO3 `0.30.1` | `uv python install 3.15` (includes `Python.h` + `libpython3.15.so`) or `sudo apt install python3-dev` |

> [!TIP]
> Make sure `~/.cargo/bin` and `~/.local/bin` are in your shell `PATH`:
> ```bash
> export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
> ```

---

## 2. 🩺 Step 1 — Run `spy doctor --probe`

Before writing code, let SPY inspect your machine and verify that embedded CPython links and runs cleanly:

```bash
cargo run --offline -p spy-cli -- doctor --probe
```

### What `spy doctor` Checks (Visual Flow)

```mermaid
flowchart TD
    Start["spy doctor --probe"] --> Plat["Detect OS, Arch, WSL2 Kernel"]
    Plat --> Rust["Find rustc, cargo, rustup"]
    Rust --> CC["Find C / C++ Compiler"]
    CC --> PyScan["Scan Python Installations"]
    PyScan --> Eval["Check Version, Python.h, Shared libpython"]
    Eval --> Pick{"Pick Best Python"}
    Pick -->|Ready| Probe["Compile + Run Live CPython C Probe"]
    Pick -->|Missing Prereqs| Warn["Show Actionable Fix Hints"]
    Probe --> Ok["Environment Ready!"]
```

### Python Discovery Priority Order

When SPY selects a Python interpreter, it checks sources in this exact order:

```text
1. PYO3_PYTHON       (explicit interpreter path override)
2. VIRTUAL_ENV       (active virtualenv bin/python3)
3. CONDA_PREFIX      (active Conda env bin/python3)
4. PATH              (python3, python, python3.16 .. python3.8)
5. ~/.local/bin      (user-installed binaries, e.g. uv shims)
6. ~/.local/share/uv/python/*/bin
7. /usr/local/bin & /usr/bin (system Python)
```

> [!IMPORTANT]
> **Why might Ubuntu's `/usr/bin/python3` show `missing prerequisites`?**
> Default Ubuntu installs ship `libpython3.x.so.1.0` for running Python, but omit the unversioned `libpython3.x.so` symlink in `LIBDIR` and `/usr/include/python3.x/Python.h` unless `python3-dev` is installed. Using a `uv`-managed Python (e.g. `~/.local/bin/python3.15`) or installing `python3-dev` solves this immediately.

---

## 3. 👋 Step 2 — Run Your First Pure Rust Program

When a `.rs` file has **no** `use python::...;` imports, SPY takes the **pure Rust fast path** and compiles directly with `rustc` — zero Cargo overhead and zero Python runtime linkage!

Look at [`examples/hello.rs`](../examples/hello.rs):

```rust
fn fib(n: u64) -> u64 {
    let mut a = 0;
    let mut b = 1;
    for _ in 0..n {
        let next = a + b;
        a = b;
        b = next;
    }
    a
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    println!("Hello from SPY Phase 0!");
    println!("fib(10) = {}", fib(10));
    if !args.is_empty() {
        println!("args = {:?}", args);
    }
}
```

Run it and forward CLI arguments after `--`:

```bash
cargo run --offline -p spy-cli -- run examples/hello.rs -- --phase 0
```

Expected output:

```text
Hello from SPY Phase 0!
fib(10) = 55
args = ["--phase", "0"]
```

---

## 4. 🐍 Step 3 — Run Your First Mixed Rust + Python Program

Create a file `first_py.rs` (or run [`examples/python_imports.rs`](../examples/python_imports.rs)):

```rust
use python::math;

fn main() -> spy_runtime::SpyResult<()> {
    // Call Python's math.sqrt(144.0) and extract an f64 into Rust
    let root: f64 = math.call("sqrt", (144.0,))?;
    let pi: f64 = math.attr("pi")?;

    println!("sqrt(144) = {root}, pi = {pi:.4}");
    Ok(())
}
```

Run it directly with SPY:

```bash
cargo run --offline -p spy-cli -- run first_py.rs
```

### What Just Happened Behind the Scenes?

```mermaid
sequenceDiagram
    participant U as Developer
    participant CLI as spy CLI
    participant P as spy-parser
    participant G as spy-codegen
    participant C as Cargo + rustc
    participant Py as Embedded CPython

    U->>CLI: spy run first_py.rs
    CLI->>P: Lex & parse first_py.rs
    P-->>CLI: Found use python::math
    CLI->>G: Lower imports to static LazyPyModule
    G-->>CLI: Valid Rust source (1:1 line numbers)
    CLI->>C: Build with cached spy-runtime + PYO3_PYTHON + rpath
    C-->>CLI: Native binary
    CLI->>Py: Execute binary & preload math module
    Py-->>U: sqrt(144) = 12, pi = 3.1416
```

---

## 5. 📦 Step 4 — Build a Standalone Release Executable

You can compile any `.rs` SPY file into a standalone native binary with `--release`:

```bash
cargo run --offline -p spy-cli -- build examples/python_objects.rs --release -o ./python_objects
./python_objects
```

Notice you do **not** need to export `LD_LIBRARY_PATH` when running `./python_objects` on Linux/WSL2 — SPY automatically embeds `-Wl,-rpath,<python_lib_dir>` into the executable!

### Cold vs Warm Build Speeds

- ❄️ **First Python build (cold cache)**: `~12.3 s` (compiles `pyo3` + `spy-runtime` once into `~/.cache/spy/target`).
- 🔥 **Subsequent edits (warm cache)**: `~205 ms` for `spy check`, `~360 ms` for debug build, and `~456 ms` for `--release` (`~608 KiB` output binary).

---

## 6. 🧭 Next Steps

- 👉 Learn every `use python::...;` form and how codegen works in [**Python Imports Guide**](PYTHON_IMPORTS.md).
- 👉 Explore `SpyObject`, `py_dict!`, slicing, and exception handling in [**Object System Cookbook**](OBJECT_SYSTEM_COOKBOOK.md).
- 👉 Try the Phase 4 mixed syntax parser on [`examples/mixed_syntax.rs`](../examples/mixed_syntax.rs) in [**Mixed Syntax & Parser Guide**](SYNTAX_AND_PARSER.md).

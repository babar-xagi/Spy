# 📦 Python Imports Guide (`use python::...`)

SPY introduces a first-class import syntax inside `.rs` files so you can import Python standard library and third-party modules directly alongside Rust `use` statements.

---

## 1. ✨ Supported Import Forms

All four `use python::...;` forms are supported at top level (and even inside function blocks):

```rust
// 1. Direct module import (binding name = `math`)
use python::math;

// 2. Aliased module import (binding name = `col`)
use python::collections as col;

// 3. Nested submodule import (dotted Python name = "os.path", binding = `ospath`)
use python::os::path as ospath;

// 4. Nested submodule without alias (dotted = "urllib.parse", binding = `parse`)
use python::urllib::parse;

// 5. Grouped braced imports (with optional aliases and trailing comma)
use python::{
    json as pyjson,
    sys as pysys,
    os::path as pathmod,
};
```

> [!WARNING]
> **Duplicate Aliases Are Caught at Compile Time**
> ```rust
> use python::math as m;
> use python::json as m; // ❌ CodegenError: duplicate Python import binding `m` at 2:1
> ```
> SPY rejects duplicate Python binding aliases before invoking `rustc`, with exact `line:column` coordinates.

---

## 2. 🧬 How `use python::...;` Lowers to Rust (`spy emit`)

SPY translates `use python::...;` statements into **lock-free `static LazyPyModule` bindings** backed by `pyo3::sync::PyOnceLock<Py<PyModule>>` while preserving **exact 1:1 line numbers** so any `rustc` error points to the exact line in your original file!

### Before vs After Lowering

Run `cargo run --offline -p spy-cli -- emit examples/python_imports.rs` to inspect the generated Rust:

```rust
// Original input (lines 1–10):
use python::math;
use python::collections as col;
use python::json as pyjson;
use python::os::path as ospath;

fn main() -> spy_runtime::SpyResult<()> {
    let root: f64 = math.call("sqrt", (144.0,))?;
    ...
}
```

```rust
// Generated output (exact same line numbers!):
#[allow(non_upper_case_globals, dead_code)] static math: spy_runtime::LazyPyModule = spy_runtime::LazyPyModule::new("math");
#[allow(non_upper_case_globals, dead_code)] static col: spy_runtime::LazyPyModule = spy_runtime::LazyPyModule::new("collections");
#[allow(non_upper_case_globals, dead_code)] static pyjson: spy_runtime::LazyPyModule = spy_runtime::LazyPyModule::new("json");
#[allow(non_upper_case_globals, dead_code)] static ospath: spy_runtime::LazyPyModule = spy_runtime::LazyPyModule::new("os.path");

fn main() -> spy_runtime::SpyResult<()> { spy_runtime::preload_lazy_or_exit(&[&math, &col, &pyjson, &ospath]);
    let root: f64 = math.call("sqrt", (144.0,))?;
    ...
}
```

### Runtime Module Caching Flow

```mermaid
flowchart LR
    Start["Program Starts (main)"] --> Preload["preload_lazy_or_exit(&[&math, ...])"]
    Preload --> GIL["Attach GIL Once"]
    GIL --> Once{"PyOnceLock Empty?"}
    Once -->|"Yes: Cold Init"| Imp["PyModule::import(py, name)\n+ Register in MODULE_CACHE"]
    Imp --> Store["Store owned PyModule handle in PyOnceLock"]
    Once -->|"No: Hot Path"| Fast["Lock-Free Pointer Read\n(Zero Mutex Overhead)"]
    Store --> Fast
```

---

## 3. 🛠️ Everything You Can Call on an Imported Module (`LazyPyModule` & `SpyModule`)

Once imported via `use python::foo;`, the binding `foo` is a `static LazyPyModule` with these methods:

| Method | Signature / Purpose | Example |
| --- | --- | --- |
| `call` | Call function with args tuple, extract Rust type `R` | `let r: f64 = math.call("sqrt", (144.0,))?;` |
| `call0` | Call zero-argument function, extract Rust type `R` | `let cwd: String = os.call0("getcwd")?;` |
| `call_obj` | Call function and keep result as [`SpyObject`](OBJECT_SYSTEM_COOKBOOK.md) | `let obj = json.call_obj("loads", (r#"{"a":1}"#,))?;` |
| `call_kw` | Call function with positional args + keyword args slice | `pyjson.call_kw("dumps", (&data,), &[("sort_keys", 1), ("indent", 2)])?` |
| `attr` | Read module constant/attribute and extract `R` | `let pi: f64 = math.attr("pi")?;` |
| `get` | Read module attribute as raw `SpyObject` | `let ver = sys.get("version")?;` |
| `instantiate` | Instantiate Python class with args tuple | `let c = col.instantiate("Counter", (vec!["a", "b", "a"],))?;` |
| `instantiate0` | Instantiate Python class with no arguments | `let d = col.instantiate0("OrderedDict")?;` |
| `bind_fn` | Pre-bind a function into a fast [`SpyCallable`](PERFORMANCE_COOKBOOK.md) | `let sqrt = math.bind_fn("sqrt")?;` |
| `module` | Obtain an owned `SpyModule` handle | `let m = math.module()?;` |
| `name` | Dotted Python module string (`&'static str`) | `assert_eq!(ospath.name(), "os.path");` |

> [!NOTE]
> Because `LazyPyModule` is a `static` (`!Copy`), borrow it (`&math`) or call `.name()` / `.module()` instead of moving it by value.

---

## 4. 🧪 Complete Walkthrough — `examples/python_imports.rs`

```rust
use python::math;
use python::collections as col;
use python::json as pyjson;
use python::os::path as ospath;

fn native_sum(n: u64) -> u64 {
    (0..n).sum()
}

fn main() -> spy_runtime::SpyResult<()> {
    let root: f64 = math.call("sqrt", (144.0,))?;
    let pi: f64 = math.attr("pi")?;

    let counter = col.instantiate("Counter", (vec!["rust", "python", "rust"],))?;
    let rust_hits: usize = counter.call_method("get", ("rust", 0))?;

    let encoded: String = pyjson.call("dumps", (vec![10, 20, 30],))?;
    let joined: String = ospath.call("join", ("spy", "phase2"))?;
    let native_total = native_sum(1_000_000);

    println!("math.sqrt(144) = {root}, pi = {pi:.4}");
    println!("Counter['rust'] = {rust_hits}");
    println!("json.dumps = {encoded}");
    println!("os.path.join = {joined}");
    println!("native_sum = {native_total}");
    println!("cached modules = {:?}", spy_runtime::cached_module_names());

    Ok(())
}
```

Output:

```text
math.sqrt(144) = 12, pi = 3.1416
Counter['rust'] = 2
json.dumps = [10, 20, 30]
os.path.join = spy/phase2
native_sum = 499999500000
cached modules = ["collections", "json", "math", "os.path"]
```

---

## 5. 🧩 Dynamic Imports & Inline Python Helper Modules

Sometimes you want to import a module name computed at runtime, or define a small Python helper class directly inside your `.rs` file:

### Dynamic Import & Cache Control

```rust
use spy_runtime::{cached_module_names, clear_module_cache, import_module, import_module_uncached};

let math = import_module("math")?;                 // Cached in global MODULE_CACHE
let fresh = import_module_uncached("math")?;       // Bypasses cache
println!("cached: {:?}", cached_module_names());
clear_module_cache();
```

### Inline Python Module (`eval_module_code`)

```rust
use spy_runtime::eval_module_code;

let code = c"
class Greeter:
    def __init__(self, prefix):
        self.prefix = prefix
    def greet(self, name):
        return f'{self.prefix}, {name}!'
";

let helper = eval_module_code(code, c"greeter.py", "inline_greeter")?;
let g = helper.instantiate("Greeter", ("Hello",))?;
let msg: String = g.call_method("greet", ("SPY",))?;
println!("{msg}"); // Hello, SPY!
```

---

## 6. 🚨 Helpful `ImportFailed` Diagnostics

If a `use python::...;` module is missing from your linked Python environment (for example, a third-party package not yet installed in your virtualenv), SPY prints an actionable error at startup instead of a bare crash:

```text
spy runtime error: failed to import Python module `pandas` using `/home/user/.local/bin/python3.15` (CPython 3.15.2): No module named 'pandas'
hint: ensure `pandas` is installed in `/home/user/.local/bin/python3.15` (e.g. `pip install pandas` or `uv pip install pandas`), or set `PYO3_PYTHON` / activate the target virtual environment
```

To target a specific virtualenv containing packages like `numpy` or `pandas`, simply activate it (`VIRTUAL_ENV`) or set `PYO3_PYTHON=/path/to/venv/bin/python`:

```bash
PYO3_PYTHON=/path/to/venv/bin/python spy run my_script.rs
```

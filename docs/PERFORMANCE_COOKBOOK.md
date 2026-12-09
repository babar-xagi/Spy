# ⚡ Performance & GIL Cookbook

One of the most important concepts in SPY is understanding **where speed comes from** and **how to avoid unnecessary Rust ↔ Python FFI overhead**.

> [!IMPORTANT]
> **The Golden Rule of SPY Performance:**
> Native Rust code in SPY runs at full native LLVM speed (`-C opt-level=3`). Python calls still execute inside CPython. The biggest speedups happen when you **run heavy loops and computation in Rust** and **batch Python calls inside a single GIL acquisition**!

---

## 1. 🔒 Understanding the Python GIL in SPY

CPython requires a thread to hold the **Global Interpreter Lock (GIL)** whenever interacting with Python objects. SPY offers **three levels** of call ergonomics vs speed — pick the right one for your code:

```mermaid
sequenceDiagram
    participant R as Rust Loop (100,000x)
    participant G as GIL Boundary
    participant P as CPython math.sqrt

    Note over R,P: Level 1: LazyPyModule::call (44.57 ms)
    R->>G: Attach GIL + getattr("sqrt") + call1 (100,000x)
    G->>P: Execute sqrt
    P-->>R: Release GIL (100,000x)

    Note over R,P: Level 2: SpyCallable bound (31.87 ms)
    R->>G: Attach GIL + call1 on cached handle (100,000x)
    G->>P: Execute sqrt (NO getattr!)
    P-->>R: Release GIL (100,000x)

    Note over R,P: Level 3: SpyRuntime::try_with_gil / session (26.24 ms)
    R->>G: Attach GIL ONCE
    loop 100,000 iterations inside GIL
        R->>P: Direct Bound::call1
    end
    G-->>R: Release GIL ONCE
```

### Real Measured Impact (`100,000 × math.sqrt`, Python 3.15.2)

```mermaid
xychart-beta
    title "100,000 math.sqrt Calls by Call Strategy (ms, Lower is Better)"
    x-axis ["Batched GIL", "CPython Local", "SpyCallable", "LazyPyModule"]
    y-axis "Median Wall Time (ms)" 0 --> 50
    bar [26.24, 27.43, 31.87, 44.57]
```

| Strategy | Median (`100k` calls) | Best For |
| --- | ---: | --- |
| **`LazyPyModule::call`** (`PyOnceLock`) | `44.57 ms` | One-off / infrequent module calls (cleanest syntax!) |
| **`SpyCallable` (`bind_fn`)** | `31.87 ms` | Reusable function handles called repeatedly across scopes |
| **`SpyRuntime::try_with_gil` / `session`** | `26.24 ms` | Hot loops calling Python thousands of times (**faster than CPython's `27.43 ms`!**) |

---

## 2. 🍳 Recipe 1: Pre-Binding Functions with `SpyCallable`

When you call the same Python function repeatedly (e.g., `math.sqrt` or `json.loads`), bind it once with `.bind_fn(...)` to eliminate repeated Python `getattr` hash lookups:

```rust
use python::math;
use spy_runtime::SpyResult;

fn fast_bound_calls() -> SpyResult<()> {
    // Look up `math.sqrt` ONCE
    let sqrt = math.bind_fn("sqrt")?;

    let mut total = 0.0_f64;
    for i in 1..=100_000_u64 {
        total += sqrt.call::<_, f64>((i,))?;
    }

    println!("total = {total:.4}");
    Ok(())
}
```

---

## 3. 🍳 Recipe 2: Batching Loops with `SpyRuntime::session` (`SpySession`)

When creating or reading thousands of Python objects (such as dictionaries, lists, or rows), hold the GIL **once** using `SpyRuntime::session`:

```rust
use python::builtins;
use spy_runtime::pyo3::prelude::*;
use spy_runtime::pyo3::types::PyDict;
use spy_runtime::{SpyResult, SpyRuntime};

fn batched_dict_workload() -> SpyResult<()> {
    let _ = builtins.name();

    let total: usize = SpyRuntime::session(|s| {
        let py = s.py();
        let table = s.dict(); // Bound<'py, PyDict> directly inside the GIL!

        for i in 0..10_000_usize {
            let key = format!("k_{i}");
            let entry = PyDict::new(py);
            entry.set_item("val", i * 3)?; // `?` converts PyErr -> RuntimeError automatically!
            table.set_item(key, entry)?;
        }

        let mut acc = 0_usize;
        for i in 0..10_000_usize {
            let key = format!("k_{i}");
            if let Some(entry) = table.get_item(key)? {
                acc += entry.get_item("val")?.extract::<usize>()?;
            }
        }
        Ok(acc)
    })?;

    println!("total = {total}"); // 149985000
    Ok(())
}
```

**Measured result** ([`benchmark/cases/object_system.rs`](../benchmark/cases/object_system.rs)):
- `SpyRuntime::session`: **`26.39 ms`** (**1.38x faster** than CPython 3.15's `36.31 ms`!)
- `SpyObject` + `py_dict!` chained: **`29.23 ms`** (**1.24x faster** than CPython!)

---

## 4. 🍳 Recipe 3: Heavy Compute in Rust, Ecosystem I/O in Python

The highest-leverage SPY pattern is running tight numeric/algorithmic loops in native Rust and calling Python **once** for serialization, visualization, or ML libraries:

```rust
use python::json as pyjson;
use spy_runtime::{py_dict, SpyResult, SpyResultExt};

fn collatz_steps(mut n: u64) -> u64 {
    let mut steps = 0;
    while n != 1 {
        if n.is_multiple_of(2) {
            n /= 2;
        } else {
            n = 3 * n + 1;
        }
        steps += 1;
    }
    steps
}

fn main() -> SpyResult<()> {
    // 1. Native Rust loop (runs at full LLVM -O3 speed!)
    let limit = 200_000_u64;
    let mut total_steps = 0_u64;
    let mut max_steps = 0_u64;
    for n in 1..=limit {
        let s = collatz_steps(n);
        total_steps += s;
        max_steps = max_steps.max(s);
    }

    // 2. Single Python call for JSON formatting
    let summary = py_dict! {
        "limit" => limit,
        "max_steps" => max_steps,
        "total_steps" => total_steps,
    }?;
    let json_text = pyjson
        .call_kw("dumps", (&summary,), &[("sort_keys", true)])?
        .as_string()?;

    println!("{json_text}");
    Ok(())
}
```

**Measured result** ([`benchmark/cases/mixed_workload.rs`](../benchmark/cases/mixed_workload.rs)):
- SPY `--release`: **`64.65 ms`**
- CPython 3.15.2: **`1,645.70 ms`** (**25.46x faster**!)

---

## 5. 🔓 Recipe 4: Releasing the GIL with `SpyRuntime::detach`

If you already hold a `Python<'py>` token inside `with_gil` / `session` and want to run CPU-intensive Rust work without blocking other Python threads, release the GIL temporarily with `SpyRuntime::detach`:

```rust
use spy_runtime::SpyRuntime;

let sum: u64 = SpyRuntime::with_gil(|py| {
    // GIL is released while this closure runs, then automatically re-acquired!
    SpyRuntime::detach(py, || (0_u64..1_000_000).sum())
});
```

---

## 6. 🏗️ Fast Compilation Tips

| Tip | Why It Helps | Measured Speed |
| --- | --- | --- |
| Keep pure-Rust utilities in `.rs` files without `use python::` | Bypasses Cargo completely via direct `rustc` | `73.1 ms` check / `147.2 ms` `--release` |
| Reuse default shared cache (`~/.cache/spy/target`) or set `SPY_TARGET_DIR` | Compiles `pyo3` + `spy-runtime` only once (`12.25 s` cold) | `204.9 ms` warm check / `456.3 ms` warm `--release` |
| Set `PYO3_PYTHON` explicitly in CI/scripts | Triggers SPY's fast-path `discover_python_priority()` early exit | Skips scanning system/uv directories |
| Use `spy ast` during Phase 4 syntax prototyping | Zero-copy `logos` lexer + parser, no `rustc` invocation | `2.91 ms` end-to-end |

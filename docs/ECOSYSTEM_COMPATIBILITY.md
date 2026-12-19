# 🌍 Python Ecosystem Compatibility & Virtualenv Guide (Phase 7)

SPY uses CPython's native dynamic import and C-API layer rather than hand-written per-library bindings. That means third-party Python packages and native C/C++/Rust extensions work directly inside `.rs` files once installed in your Python environment or virtual environment.

---

## 🧭 How SPY Discovers & Activates Virtual Environments

```mermaid
flowchart TD
    Start["spy run / build / doctor"] --> Priority["Priority Python Discovery:\n1. PYO3_PYTHON\n2. VIRTUAL_ENV\n3. CONDA_PREFIX\n4. Local ./.venv/pyvenv.cfg\n5. PATH / uv / System"]
    Priority --> Probe["Probe sys.prefix, sys.base_prefix,\nsite-packages, Python.h, libpython"]
    Probe --> Build["Compile with PYO3_PYTHON\n+ Unix -Wl,-rpath"]
    Build --> Bake["If venv: Bake configure_site_packages()\ninto main() + Set SPY_SITE_PACKAGES"]
    Bake --> Run["Runtime Execution:\nsite.addsitedir() + Preload Imports\n(Works Even Outside Activated Shell!)"]
```

- ✅ **Zero-config project `.venv`**: If you create `.venv` in your project root (`uv venv .venv`), `spy doctor`, `spy run`, `spy check`, and `spy build` detect and select it automatically!
- ✅ **Standalone `spy build` binaries keep venv access**: SPY bakes the build-time virtualenv `site-packages` into `configure_site_packages(&[...])`, so running `./pandas_numpy` later still resolves `pandas`, `numpy`, and `.pth` files even without `source .venv/bin/activate`.
- ✅ **Runtime override**: Exporting `VIRTUAL_ENV`, `CONDA_PREFIX`, or `SPY_SITE_PACKAGES` at runtime adds those `site-packages` directories on top of the embedded interpreter's `sys.path`.

---

## ✅ Verified Ecosystem Compatibility Matrix

Live-verified on **Linux WSL2 (`x86_64`)** with **`rustc 1.100.1`**, **`CPython 3.15.2`**, **`pyo3 0.30.1`**, and **`uv 0.13.13`** (`.venv`):

| Package / Component | Tested Version | Native C-Extension? | Status | Verified Capabilities |
| --- | :---: | :---: | :---: | --- |
| **Pandas** (`pandas`) | `3.1.2` | ✅ Yes | ✅ Verified Live | `pd.DataFrame` from dicts & Rust `Vec`, column arithmetic (`+`, `*`), boolean masks (`>`, `>=`, `<=`, `==`, `&`, `~`), multi-axis `.loc[0:2, "name"]`, `.iloc[1, 2]`, `.loc[1, "score"] = 70`, `groupby().mean()`, `pd.read_csv(io.StringIO(...))`, `Series` → `Vec<T>` |
| **NumPy** (`numpy`) | `2.5.5` | ✅ Yes | ✅ Verified Live | 1D/2D `np.array`, broadcasting (`arr * 2.0 + 5.0`), boolean mask `arr[arr > 15.0]`, multi-axis `mat[:, 1]`, `np.mean`, `np.any`, automatic scalar `.item()` (`np.int64`, `np.float64`, `np.bool_`) & `.tolist()` (`Vec<f64>`, `Vec<Vec<f64>>`) extraction |
| **SQLite3** (`sqlite3`) | CPython `3.15.2` | ✅ Yes (`_sqlite3`) | ✅ Verified Live | In-memory SQLite DB, `CREATE TABLE`, `INSERT`, `SELECT ... ORDER BY` → `Vec<(String, i64)>` |
| **zlib** (`zlib`) | CPython `3.15.2` | ✅ Yes | ✅ Verified Live | Zero-box `SpyBytes` binary compression (`level=9`) & decompression roundtrip |
| **Decimal** (`decimal`) | CPython `3.15.2` | ✅ Yes (`_decimal`) | ✅ Verified Live | Exact decimal arithmetic `(a + b * 2).__str__()` & rich comparison `a > b` |
| **Stdlib** (`json`, `math`, `statistics`, `collections`, `hashlib`, `types`, `io`, `os.path`) | CPython `3.15.2` | Mixed | ✅ Verified Live | Full Phase 1–6 suite + standalone binaries |
| **Virtualenvs** (`uv venv`, `VIRTUAL_ENV`) | `uv 0.13.13` | — | ✅ Verified Live | Local `.venv` auto-discovery, `spy doctor` site-packages report, standalone binary execution with `VIRTUAL_ENV` unset |
| **Matplotlib / Scikit-learn / PyTorch / TensorFlow** | Generic CPython | ✅ Yes | 🟡 Generic Bridge Ready | Works through the same dynamic `use python::...;` + `.venv` bridge (note: CPython 3.15 wheel availability depends on each upstream package; use a Python 3.12/3.13 `.venv` if a library lacks 3.15 wheels!) |

---

## 🐼 Real Pandas & NumPy Quickstart

### 1. Create a Project Virtualenv & Install Packages

```bash
uv venv .venv
uv pip install --python .venv/bin/python numpy pandas

# Verify SPY sees `.venv` and its `site-packages`
cargo run --offline -p spy-cli -- doctor
```

### 2. Run the Live Pandas & NumPy Examples

```bash
# Original roadmap Pandas + NumPy + JSON + Rust example
cargo run --offline -p spy-cli -- run examples/mixed_syntax.rs

# Full Phase 7 showcase: boolean masks, arithmetic, .loc/.iloc, groupby, CSV, 2D NumPy
cargo run --offline -p spy-cli -- run examples/pandas_numpy.rs
```

### 3. Idiomatic Pandas & NumPy Patterns Supported in SPY

```rust
use python::numpy as np;
use python::pandas as pd;

fn main() {
    let bonus = vec![5, 10, 15, 20];
    let df = pd.DataFrame({
        "name": ["Alice", "Bob", "Carol", "Dave"],
        "score": [80, 65, 95, 72],
        "bonus": bonus
    });

    // Vectorized column arithmetic & assignment
    df["total"] = df["score"] + df["bonus"] * 2;

    // Boolean mask filtering (uses CPython rich_compare, NOT bool coercion!)
    let high = df[df["score"] > 75];
    let band = df[(df["score"] >= 70) & (df["score"] <= 90)];
    let not_alice = df[~(df["name"] == "Alice")];

    // Multi-axis .loc / .iloc indexing & mutation
    let top_names: Vec<String> = df.loc[0:2, "name"];
    let cell: i64 = df.iloc[1, 1];
    df.loc[1, "score"] = 70;

    // NumPy 2D slicing & automatic scalar/matrix extraction
    let mat = np.array([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]);
    let col1: Vec<f64> = mat[:, 1];
    let has_big: bool = np.any(mat > 5.0);

    println!("{top_names:?} cell={cell} col1={col1:?} has_big={has_big}");
    let _ = (high, band, not_alice);
}
```

> [!TIP]
> **NumPy Scalars & `json.dumps`:** Just like in standard Python, `df["B"].max()` returns a `numpy.int64` which Python's `json.dumps` refuses to serialize directly (`TypeError: Object of type int64 is not JSON serializable`). Either extract it to Rust (`let maximum: i64 = df["B"].max();`) or call `maximum.item()` before passing it to `json.dumps`.

---

## ⚠️ Known Limitations & Current Workarounds

To keep expectations grounded in reality, here is what is **not yet implemented** and how to handle it today:

| Feature / Pattern | Status | Workaround Today | Target Phase |
| --- | :---: | --- | :---: |
| **Python `lambda` / Rust closures passed as Python callbacks** (`df["A"].apply(lambda x: x * 2)`) | 🔜 Planned | Use vectorized Pandas/NumPy ops (`df["A"] * 2`), `df.eval(...)`, or inline Python helper via `spy_runtime::eval_module_code` | **Phase 8** |
| **Python list/dict comprehensions** (`[x * 2 for x in xs]`) | ❌ Not SPY syntax | Use native Rust `for` / `.iter().map().collect()` (faster!) or vectorized NumPy | Keep Rust-native |
| **Python `with` context managers** (`with open(...) as f:`) | ❌ Not SPY syntax | Call `.close()` explicitly, or use Rust `std::fs` / `std::io` | Keep Rust-native |
| **Python `**kwargs` unpacking / `*args` splat** (`func(*args, **kw)`) | 🔜 Planned | Pass positional args and explicit keyword arguments (`func(a, b=1)`) | **Phase 8** |
| **Zero-copy large NumPy / Arrow buffer sharing** | 🔜 Planned | Current `Vec<T>` extraction uses `.tolist()` C conversion (fast for small/medium arrays; avoid copying millions of floats back and forth every loop) | **Phase 9** |
| **Interactive GUI plotting on headless WSL2** (`plt.show()`) | ⚠️ Host-dependent | Call `matplotlib.use("Agg")` and `plt.savefig("plot.png")` on headless Linux/WSL2 | Host env |
| **Packages lacking CPython 3.15 wheels** (e.g., older PyTorch/TF builds) | ⚠️ Upstream Python | Create a Python 3.12 or 3.13 venv (`uv venv --python 3.12 .venv`) — SPY automatically discovers and builds against it! | **Phase 10** (`spy.toml`) |

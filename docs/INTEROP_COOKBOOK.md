# 🔁 Rust ↔ Python Interoperability Cookbook (Phase 6)

Phase 6 makes transferring data between **native Rust** and **embedded CPython** feel seamless in both directions — without moving your Rust variables, without manual PyO3 boilerplate, and with clear type-mismatch diagnostics when a conversion fails.

---

## 🧠 Mental Model: Two-Way Data Flow

```mermaid
flowchart LR
    RustVals["Rust Values\n(i32, i64, f32, f64, bool, String,\nVec, HashMap, Option, Tuple, SpyBytes, Struct)"] -->|"Borrow via SpyToPy\n(Never Moves Rust Vars!)"| PySide["CPython Objects\n(int, float, bool, str, list,\ndict, None, tuple, bytes)"]
    PySide -->|"Typed let / fn return /\ntuple unpack / extract"| BackRust["Native Rust Types\n(Validated via ConversionError)"]
```

- ✅ **Borrow-Safe Rust → Python (`SpyToPy`)**: Passing `numbers: Vec<i64>`, `weights: HashMap<String, f64>`, `name: String`, or `user: User` into Python borrows them (`&val`) — your Rust variables stay valid afterward!
- ✅ **Automatic Python → Rust Extraction**: Annotate a `let` binding, tuple pattern, or Rust function return type, and SPY extracts directly inside the same single-GIL session.
- ✅ **Clear `ConversionError` Diagnostics**: Type mismatches report both the actual Python type and the target Rust type (e.g. `failed to convert Python 'str' into Rust 'i64'`).

---

## 📊 Complete Supported Type Matrix

| Rust Type | Python Equivalent | Rust → Python | Python → Rust |
| --- | --- | :---: | :---: |
| `i8..i128`, `isize`, `u8..u128`, `usize` (`i32`, `i64`) | `int` | ✅ | ✅ |
| `f32`, `f64` | `float` | ✅ | ✅ (also accepts Python `int`) |
| `bool` | `bool` | ✅ | ✅ |
| `String`, `&str`, `Cow<str>`, `char` | `str` | ✅ | ✅ (`String`, `char`) |
| `Vec<T>`, `&[T]`, `[T; N]` | `list` (any iterable on `to_vec`) | ✅ | ✅ |
| `HashMap<K, V>`, `BTreeMap<K, V>` | `dict` | ✅ | ✅ |
| `HashSet<T>`, `BTreeSet<T>` | `set` (any iterable on `to_hashset`/`to_btreeset`) | ✅ | ✅ |
| `Option<T>` | `None` / value | ✅ | ✅ |
| `(A,)` .. `(A, B, C, D, E, F)` | `tuple` | ✅ | ✅ |
| `SpyBytes` | `bytes` / `bytearray` (zero-box!) | ✅ | ✅ |
| `SpyObject` (`Vec<SpyObject>`, `HashMap<K, SpyObject>`, `Option<SpyObject>`) | any Python object | ✅ | ✅ |
| Custom Rust `struct` via `impl_spy_record!` | `dict` or Python object attributes | ✅ | ✅ |

---

## 🍳 Recipe 1: Passing Rust `Vec`, `HashMap`, `Option`, & Tuples to Python

```rust
use std::collections::{BTreeMap, HashMap};

fn main() {
    let numbers: Vec<i64> = vec![10, 20, 30];
    let mut weights: HashMap<String, f64> = HashMap::new();
    weights.insert("alpha".to_owned(), 0.75);
    weights.insert("beta".to_owned(), 0.25);

    let tag: Option<String> = Some("prod".to_owned());
    let note: Option<String> = None;
    let coords: (i64, i64) = (42, 99);

    let payload = {
        "numbers": numbers,
        "weights": weights,
        "tag": tag,
        "note": note,
        "coords": coords
    };

    // Original Rust variables are NEVER moved!
    assert_eq!(numbers.len(), 3);
    assert_eq!(weights.len(), 2);

    // Extract directly back into native Rust types
    let back_nums: Vec<i64> = payload["numbers"];
    let back_weights: BTreeMap<String, f64> = payload["weights"];
    let back_tag: Option<String> = payload["tag"];
    let back_note: Option<String> = payload["note"];
    let (cx, cy): (i64, i64) = payload["coords"];

    println!("{back_nums:?} {back_weights:?} {back_tag:?} {back_note:?} ({cx}, {cy})");
}
```

With Pandas installed, the roadmap example works identically:

```rust
use python::pandas as pd;

fn main() {
    let numbers = vec![10, 20, 30];
    let df = pd.DataFrame({
        "Numbers": numbers
    });
    println!("{}", df);
}
```

---

## 🍳 Recipe 2: Tuple Destructuring & Bare Variable Coercion

You can unpack Python tuples either into `SpyObject` variables (unannotated) or directly into native Rust types (annotated), and coerce any existing `SpyObject` variable directly into a Rust type:

```rust
use python::collections as col;

fn main() {
    let counts = col.Counter(["rust", "python", "rust", "spy", "rust"]);
    let top_entry = counts.most_common(1)[0];

    // 1. Unannotated tuple destructuring -> (SpyObject, SpyObject)
    let (word_py, hits_py) = top_entry;
    let upper: String = word_py.upper();

    // 2. Typed tuple destructuring -> native Rust (String, i64)
    let (word, hits): (String, i64) = top_entry;

    // 3. Bare SpyObject variable -> typed Rust extraction (borrows `&hits_py`)
    let hits_i64: i64 = hits_py;

    println!("{upper} / {word}: {hits} (also {hits_i64})");
}
```

---

## 🍳 Recipe 3: Typed Rust Functions Powered Directly by Python

Return a Python expression directly from a typed Rust function (`fn -> T`, `fn -> SpyResult<T>`, or `if`/`else` branches) — SPY reads the function's return type and automatically extracts the result:

```rust
use python::math;
use python::statistics as stats;
use spy_runtime::{SpyObject, SpyResult};

fn py_mean(nums: &[f64]) -> f64 {
    stats.mean(nums)
}

fn checked_sqrt(x: f64) -> SpyResult<f64> {
    math.sqrt(x)
}

fn pick_column(data: &SpyObject, use_a: bool) -> Vec<i64> {
    if use_a {
        data["a"]
    } else {
        data["b"]
    }
}
```

---

## 🍳 Recipe 4: Iterating Over Python Iterables with Rust `for` Loops

`SpyObject` and `&SpyObject` implement `IntoIterator<Item = SpyObject>`, and SPY automatically binds the loop variable as `BindingKind::PythonObject` so you can call Python methods or coerce each element inside the loop:

```rust
fn main() {
    let payload = {"tags": ["rust", "python", "spy"], "nums": [1, 2, 3, 4]};

    for tag in payload["tags"] {
        let up: String = tag.upper();
        println!("tag: {up}");
    }

    let items = payload["nums"];
    let mut total: i64 = 0;
    for item in &items {
        let n: i64 = item;
        total += n;
    }
    println!("total = {total}");
}
```

---

## 🍳 Recipe 5: Zero-Box Binary Data (`SpyBytes` ↔ Python `bytes`)

Use `SpyBytes` to pass raw binary buffers directly to and from Python `bytes` / `bytearray` without converting each byte to a Python `int`:

```rust
use python::hashlib;
use spy_runtime::SpyBytes;

fn main() {
    let data = SpyBytes::from(b"hello SPY".as_slice());
    let digest: SpyBytes = hashlib.sha256(data).digest();
    println!("SHA-256 length = {} bytes", digest.len());
}
```

---

## 🍳 Recipe 6: Custom Rust Structs ↔ Python Dicts / Objects (`impl_spy_record!`)

Use the zero-dependency `spy_runtime::impl_spy_record!` macro to enable direct two-way conversion between any Rust struct and Python dictionaries, dataclasses, or `SimpleNamespace` objects:

```rust
use python::json;
use python::types;
use spy_runtime::impl_spy_record;

#[derive(Debug, PartialEq)]
struct User {
    name: String,
    age: i64,
    scores: Vec<f64>,
    active: bool,
}

impl_spy_record!(User {
    name: String,
    age: i64,
    scores: Vec<f64>,
    active: bool,
});

fn main() {
    let ada = User {
        name: "Ada".to_owned(),
        age: 36,
        scores: vec![98.5, 99.0, 100.0],
        active: true,
    };

    // Rust struct -> Python dict -> JSON -> Python dict -> Rust struct
    let encoded: String = json.dumps(ada, sort_keys=true);
    let from_dict: User = json.loads(encoded);
    assert_eq!(from_dict, ada);

    // Python SimpleNamespace (attribute access fallback!) -> Rust struct
    let ns = types.SimpleNamespace(name="Grace", age=85, scores=[95.0, 97.5], active=true);
    let from_ns: User = ns;
    println!("from dict: {from_dict:?}\nfrom namespace: {from_ns:?}");
}
```

---

## 🍳 Recipe 7: Handling Conversion Errors Cleanly (`SpyResult<T>`)

When a Python value doesn't match the target Rust type, capture `SpyResult<T>` to inspect `RuntimeError::ConversionError`:

```rust
use spy_runtime::SpyResult;

fn main() {
    let payload = {"tag": "prod"};
    let parsed: SpyResult<i64> = payload["tag"];
    match parsed {
        Ok(n) => println!("got {n}"),
        Err(err) => println!("conversion error: {err}"),
        // Prints: failed to convert Python `str` into Rust `i64`: 'str' object cannot be interpreted as an integer
    }
}
```

---

## ▶️ Run the Complete Phase 6 Showcase

```bash
cargo run --offline -p spy-cli -- run examples/rust_python_interop.rs
```

See the full runnable file in [`examples/rust_python_interop.rs`](../examples/rust_python_interop.rs).

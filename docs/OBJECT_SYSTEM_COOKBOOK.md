# 🧩 Python Object System Cookbook (Phase 3)

This cookbook gives you practical, copy-pasteable recipes for working with Python objects (`SpyObject`), dictionaries, lists, slicing, nested navigation, fluent chaining, Rust ↔ Python conversions, and Python exception handling inside `.rs` files.

---

## 🧠 Mental Model: How `SpyObject` Works

A `SpyObject` is a safe, reference-counted Rust wrapper around Python's `Py<PyAny>`:

```mermaid
flowchart TD
    Rust["Rust Code\n(SpyObject owns a PyAny handle)"] -->|"Method / Index / Attr call"| GIL["Attach GIL Automatically"]
    GIL --> PyObj["Live CPython Object\n(dict, list, DataFrame, class instance...)"]
    PyObj -->|"Success"| Wrap["Returns SpyResult of SpyObject or Rust T"]
    PyObj -->|"Python Exception"| Err["Returns Err(RuntimeError::PythonException)"]
    Rust -->|"Drops out of scope"| RAII["Automatic Py_DecRef via Drop\n(No Manual Free Needed!)"]
```

- ✅ **Memory & Refcount Safe**: Rust's `Drop` automatically decrements Python's reference count when a `SpyObject` leaves scope — even across nested expressions and early `?` returns!
- ✅ **Pass Directly Back to Python**: `SpyObject` and `&SpyObject` implement `IntoPyObject`, so you can pass `&scores` or `payload` straight into any Python function or macro without manual unwrapping.

---

## 🍳 Recipe 1: Creating Python Lists, Dicts & Scalars

### Using `py_list!` and `py_dict!` Macros (Heterogeneous Types!)

Both macros accept **mixed Rust types** (ints, floats, strings, bools, and nested `SpyObject`s!) and compose seamlessly with `?`:

```rust
use spy_runtime::{py_dict, py_list, SpyResult};

fn build_payload() -> SpyResult<()> {
    // Heterogeneous Python list
    let mixed = py_list![10, 3.14, "hello", true]?;

    // Empty containers
    let empty_list = py_list![]?;
    let empty_dict = py_dict! {}?;

    // Nested Python dictionary using `?` directly inside!
    let config = py_dict! {
        "engine" => "SPY",
        "phase" => 3,
        "items" => mixed,
        "flags" => py_dict! {
            "debug" => false,
            "retries" => 3,
        }?,
    }?;

    println!("config = {config}");
    println!("empty counts = {}, {}", empty_list.len()?, empty_dict.len()?);
    Ok(())
}
```

### Using `SpyObject` Constructors (Homogeneous Rust Iterators)

```rust
use spy_runtime::{SpyObject, SpyResult};

fn from_iterators() -> SpyResult<()> {
    let none = SpyObject::none();
    assert!(none.is_none());

    let py_num = SpyObject::from_rust(42_i64)?;
    let empty_d = SpyObject::new_dict();
    let empty_l = SpyObject::new_list();

    // Build from Rust iterators
    let nums = SpyObject::list_from([10, 20, 30, 40])?;
    let pairs = SpyObject::dict_from([("alpha", 1), ("beta", 2)])?;

    println!("{py_num}, {empty_d}, {empty_l}, {nums}, {pairs}");
    Ok(())
}
```

---

## 🍳 Recipe 2: Reading, Checking & Mutating Attributes

Use `attr`, `get_attr`, `set_attr`, and `has_attr` on any Python class instance or object:

```rust
use spy_runtime::{eval_module_code, SpyResult};

fn attributes_recipe() -> SpyResult<()> {
    let mod_code = c"
class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y
";
    let geom = eval_module_code(mod_code, c"point.py", "cookbook_point")?;
    let pt = geom.instantiate("Point", (3, 4))?;

    // Check attribute existence (`hasattr(pt, "x")`)
    assert!(pt.has_attr("x")?);
    assert!(!pt.has_attr("z")?);

    // Read & extract directly into Rust
    let x: i64 = pt.get_attr("x")?;

    // Read as a SpyObject
    let y_obj = pt.attr("y")?;

    // Mutate attribute (`pt.x = 10`)
    pt.set_attr("x", 10)?;

    println!("old x={x}, y={y_obj}, new x={}", pt.get_attr::<i64>("x")?);
    Ok(())
}
```

---

## 🍳 Recipe 3: Indexing, Mutation, Deletion & Python Slicing

```rust
use spy_runtime::{py_dict, py_list, SpyResult};

fn indexing_and_slicing() -> SpyResult<()> {
    // --- Dict indexing, mutation, deletion, membership ---
    let user = py_dict! { "name" => "Ada", "score" => 95 }?;

    let name: String = user.at_as("name")?;      // Index + extract in one GIL attach
    let score_obj = user.at("score")?;           // Same as user.get_item("score")
    assert!(user.contains("name")?);             // `"name" in user`
    assert_eq!(user.len()?, 2);                  // `len(user)`
    assert!(!user.is_empty()?);

    user.set_item("role", "engineer")?;          // `user["role"] = "engineer"`
    user.del_item("score")?;                     // `del user["score"]`
    assert!(!user.contains("score")?);

    // --- List indexing & Python slicing (`nums[start:stop:step]`) ---
    let nums = py_list![10, 20, 30, 40, 50]?;

    let middle = nums.slice(Some(1), Some(4), None)?;     // nums[1:4] -> [20, 30, 40]
    let evens = nums.slice(None, None, Some(2))?;         // nums[::2] -> [10, 30, 50]
    let reversed = nums.slice(None, None, Some(-1))?;     // nums[::-1] -> [50, 40, 30, 20, 10]
    let last_item: i64 = nums.at_as(-1_isize)?;           // nums[-1] -> 50

    // Python equality (`==`)
    assert!(middle.eq_py(vec![20, 30, 40])?);

    println!("{name} ({score_obj}): middle={middle}, evens={evens}, rev={reversed}, last={last_item}");
    Ok(())
}
```

---

## 🍳 Recipe 4: Nested Navigation & Fluent `SpyResultExt` Chaining

SPY gives you **two** clean ways to traverse deep Python structures:

### Option A — Fluent Chaining (`SpyResultExt`)

Import `spy_runtime::SpyResultExt` to chain `.at(...)`, `.attr(...)`, `.method(...)`, `.slice(...)`, and `.as_*()` directly on `SpyResult<SpyObject>` with a **single `?` at the end**:

```rust
use spy_runtime::{py_dict, py_list, SpyResult, SpyResultExt};

fn fluent_chaining() -> SpyResult<()> {
    let data = py_dict! {
        "metrics" => py_dict! {
            "mean" => 25.5_f64,
            "scores" => py_list![10, 20, 30, 40]?,
        }?,
    }?;

    // Chain cleanly without intermediate `?` noise!
    let mean: f64 = data.at("metrics").at("mean").as_f64()?;
    let tail_len: usize = data.at("metrics").at("scores").slice(Some(1), None, None).len()?;

    println!("mean={mean}, tail_len={tail_len}");
    Ok(())
}
```

### Option B — Multi-Hop Single-GIL `navigate(&[SpyPathStep])`

When traversing several hops at once, `navigate` acquires the GIL **only once** for the entire path:

```rust
use spy_runtime::{py_dict, py_list, SpyPathStep, SpyResult, SpyResultExt};

fn single_gil_navigation() -> SpyResult<()> {
    let payload = py_dict! {
        "scores" => py_list![10, 20, 30, 40]?,
    }?;

    // Equivalent to `payload["scores"][2]` in ONE GIL acquisition:
    let third: i64 = payload
        .navigate(&[SpyPathStep::Key("scores"), SpyPathStep::Index(2)])
        .as_i64()?;

    // Also supports `SpyPathStep::Attr("name")` for mixed object/dict paths!
    println!("third = {third}");
    Ok(())
}
```

---

## 🍳 Recipe 5: Calling Methods & Callables (Positional + Keyword Args)

```rust
use python::json as pyjson;
use spy_runtime::{py_dict, SpyResult, SpyResultExt};

fn calls_and_kwargs() -> SpyResult<()> {
    let text = spy_runtime::SpyObject::from_rust("  hello spy world  ")?;

    // Zero-arg method extracting Rust String
    let trimmed: String = text.call_method0("strip")?;

    // Method returning a SpyObject for further chaining
    let words: Vec<String> = text.method0("strip").method0("split")?.to_vec()?;

    // Keyword arguments on module or object (`method_kw` / `call_kw`)
    let data = py_dict! { "b" => 2, "a" => 1 }?;
    let pretty: String = pyjson
        .call_kw("dumps", (&data,), &[("sort_keys", 1_i32), ("indent", 2)])?
        .as_string()?;

    // Convert any callable SpyObject into a fast SpyCallable
    let upper_fn = text.attr("upper")?.into_callable();
    let loud: String = upper_fn.call0()?;

    println!("{trimmed} | {words:?} | {loud}\n{pretty}");
    Ok(())
}
```

---

## 🍳 Recipe 6: Converting Between Python & Rust Values

| Conversion Goal | Method | Notes |
| --- | --- | --- |
| Generic Rust extraction | `obj.extract::<T>()?` | Works with any PyO3 `FromPyObjectOwned` type |
| Primitives | `as_bool()`, `as_i64()`, `as_f64()`, `as_string()` | Readable shorthand helpers |
| Python truthiness | `obj.is_truthy()?` | Evaluates Python `bool(obj)` |
| `None` check | `obj.is_none()` | Fast check without error |
| Sequence → `Vec<T>` | `obj.to_vec::<i64>()?` | Extracts Python list/tuple into `Vec<T>` |
| Dict → `HashMap<K, V>` | `obj.to_hashmap::<String, i64>()?` | Extracts Python dict into Rust `HashMap` |
| Generic iteration | `obj.iter_objects()?` | Collects any Python iterable into `Vec<SpyObject>` |
| Type & formatting | `type_name()?`, `repr()?`, `str_value()?` | Plus `println!("{obj}")` (`Display`) & `{obj:?}` (`Debug`) |

---

## 🍳 Recipe 7: Handling Python Exceptions Safely

Every fallible Python operation returns `SpyResult<T>` (`Result<T, RuntimeError>`). When Python raises an exception (`KeyError`, `ValueError`, `TypeError`, `ZeroDivisionError`, etc.), SPY captures the exception type, message, and formatted Python traceback inside `RuntimeError::PythonException`:

```rust
use spy_runtime::{py_dict, RuntimeError, SpyResult};

fn handle_exceptions() -> SpyResult<()> {
    let payload = py_dict! { "ok" => 1 }?;

    match payload.at("missing_key") {
        Ok(val) => println!("found {val}"),
        Err(RuntimeError::PythonException {
            exc_type,
            message,
            traceback,
        }) => {
            println!("Python raised {exc_type}: {message}");
            if let Some(tb) = traceback {
                println!("Traceback:\n{tb}");
            }
        }
        Err(other) => return Err(other),
    }

    Ok(())
}
```

---

## 🧪 Full Runnable Phase 3 Example

Run [`examples/python_objects.rs`](../examples/python_objects.rs) to see all these recipes working together:

```bash
cargo run --offline -p spy-cli -- run examples/python_objects.rs
```

Output:

```text
mean=25.00, stdev=12.9099
scores[2]=30, nested_mean=25.00, tail=[20, 30, 40]
{
  "engine": "SPY",
  "metrics": {
    "mean": 25.0,
    "stdev": 12.909944487358056
  },
  "phase": 3,
  "scores": [
    10,
    20,
    30,
    40
  ]
}
caught Python exception: KeyError: 'missing_key'
```

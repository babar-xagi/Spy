// Phase 6 — Rust <-> Python Interoperability Showcase.
// Run directly with: `spy run examples/rust_python_interop.rs`

use std::collections::{BTreeMap, HashMap};

use python::collections as col;
use python::hashlib;
use python::json;
use python::statistics as stats;
use python::types;

use spy_runtime::{impl_spy_record, SpyBytes, SpyObject, SpyResult};

#[derive(Debug, PartialEq)]
struct User {
    name: String,
    age: i64,
    scores: Vec<f64>,
    active: bool,
}

// One-line two-way Rust struct <-> Python dict / object bridge
impl_spy_record!(User {
    name: String,
    age: i64,
    scores: Vec<f64>,
    active: bool,
});

// Typed Rust function powered directly by a Python tail expression (auto-extracted to `f64`)
fn py_mean(nums: &[f64]) -> f64 {
    stats.mean(nums)
}

// Typed Rust function returning a reversed `Vec<i64>` via Python slicing
fn py_reverse(nums: &[i64]) -> Vec<i64> {
    let holder = {"nums": nums};
    holder["nums"][::-1]
}

fn main() {
    // 1. Primitives + Vec<T> + HashMap<K, V> + Option<T> + Tuples (Rust -> Python, borrow-safe)
    let count: i32 = 3;
    let scale: f32 = 1.5;
    let numbers: Vec<i64> = vec![10, 20, 30];
    let mut weights: HashMap<String, f64> = HashMap::new();
    weights.insert("alpha".to_owned(), 0.75);
    weights.insert("beta".to_owned(), 0.25);
    let maybe_tag: Option<String> = Some("prod".to_owned());
    let no_note: Option<String> = None;
    let coords: (i64, i64) = (42, 99);

    let payload = {
        "count": count,
        "scale": scale,
        "numbers": numbers,
        "weights": weights,
        "tag": maybe_tag,
        "note": no_note,
        "coords": coords,
        "tags": ["rust", "python", "spy"]
    };

    // Original Rust values remain completely usable (borrowed, never moved!)
    assert_eq!(numbers, vec![10, 20, 30]);
    assert_eq!(weights.len(), 2);

    // 2. Python -> Rust extraction across all roadmap types
    let back_count: i32 = payload["count"];
    let back_scale: f32 = payload["scale"];
    let back_nums: Vec<i64> = payload["numbers"];
    let back_weights: BTreeMap<String, f64> = payload["weights"];
    let back_tag: Option<String> = payload["tag"];
    let back_note: Option<String> = payload["note"];
    let (cx, cy): (i64, i64) = payload["coords"];

    assert_eq!(back_count, 3);
    assert!((back_scale - 1.5).abs() < 1e-6);
    assert_eq!(back_nums, vec![10, 20, 30]);
    assert_eq!(back_tag.as_deref(), Some("prod"));
    assert_eq!(back_note, None);
    assert_eq!((cx, cy), (42, 99));

    // 3. Bare PythonObject variable -> typed Rust extraction + untyped tuple destructuring
    let counts = col.Counter(["rust", "python", "rust", "spy", "rust"]);
    let top_entry = counts.most_common(1)[0];
    let (top_word_py, top_hits_py) = top_entry;
    let top_word_upper: String = top_word_py.upper();
    let (top_word, top_hits): (String, i64) = top_entry;
    assert_eq!(top_word, "rust");
    assert_eq!(top_word_upper, "RUST");
    assert_eq!(top_hits, 3);
    assert_eq!(top_hits_py.as_i64().unwrap(), 3);

    // 4. Native Rust `for` loop iterating directly over Python iterables
    let mut upper_tags: Vec<String> = Vec::new();
    for tag in payload["tags"] {
        let up: String = tag.upper();
        upper_tags.push(up);
    }
    assert_eq!(upper_tags, vec!["RUST", "PYTHON", "SPY"]);

    // 5. Typed Rust helper functions backed by Python expressions
    let avg = py_mean(&[10.0, 20.0, 30.0, 40.0]);
    let rev = py_reverse(&numbers);
    assert!((avg - 25.0).abs() < 1e-12);
    assert_eq!(rev, vec![30, 20, 10]);

    // 6. Nested `Vec<SpyObject>` & `HashMap<String, SpyObject>` extraction
    let py_rows: Vec<SpyObject> = payload["tags"];
    assert_eq!(py_rows.len(), 3);

    // 7. Zero-box binary `SpyBytes` <-> Python `bytes` (SHA-256 via stdlib `hashlib`)
    let raw_bytes = SpyBytes::from(b"hello SPY".as_slice());
    let digest: SpyBytes = hashlib.sha256(raw_bytes).digest();
    assert_eq!(digest.len(), 32);

    // 8. Custom Rust struct <-> Python dict & SimpleNamespace (`impl_spy_record!`)
    let ada = User {
        name: "Ada".to_owned(),
        age: 36,
        scores: vec![98.5, 99.0, 100.0],
        active: true,
    };
    let encoded_user: String = json.dumps(ada, sort_keys=true);
    let restored_from_dict: User = json.loads(encoded_user);
    assert_eq!(restored_from_dict, ada);

    let ns = types.SimpleNamespace(name="Grace", age=85, scores=[95.0, 97.5], active=true);
    let restored_from_ns: User = ns;
    assert_eq!(restored_from_ns.name, "Grace");
    assert_eq!(restored_from_ns.age, 85);

    // 9. Rich `ConversionError` diagnostic when Python type mismatches target Rust type
    let bad_conv: SpyResult<i64> = payload["tag"];
    let conv_msg = bad_conv.unwrap_err().to_string();
    assert!(conv_msg.contains("Python `str`"));
    assert!(conv_msg.contains("Rust `i64`"));

    println!("weights={back_weights:?}, coords=({cx}, {cy}), avg={avg:.1}, rev={rev:?}");
    println!("top=({top_word}, {top_hits}), upper_tags={upper_tags:?}, sha256_bytes={}", digest.len());
    println!("struct roundtrip ok: {restored_from_dict:?}");
    println!("namespace -> struct ok: {restored_from_ns:?}");
    println!("conversion diagnostic: {conv_msg}");
}

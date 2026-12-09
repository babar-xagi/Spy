use python::builtins;

use spy_runtime::pyo3::prelude::*;
use spy_runtime::pyo3::types::PyDict;
use spy_runtime::{py_dict, SpyObject, SpyResult, SpyResultExt, SpyRuntime};

fn main() -> SpyResult<()> {
    let mode = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "object".to_owned());
    let n = 10_000usize;
    let _ = builtins.name();

    let total: usize = match mode.as_str() {
        "session" => SpyRuntime::session(|s| {
            let py = s.py();
            let items = s.dict();
            for i in 0..n {
                let key = format!("k_{i}");
                let entry = PyDict::new(py);
                entry.set_item("val", i * 3)?;
                items.set_item(key, entry)?;
            }
            let mut acc = 0usize;
            for i in 0..n {
                let key = format!("k_{i}");
                if let Some(entry) = items.get_item(key)? {
                    acc += entry.get_item("val")?.extract::<usize>()?;
                }
            }
            Ok(acc)
        })?,
        _ => {
            let table = SpyObject::new_dict();
            for i in 0..n {
                let key = format!("k_{i}");
                let entry = py_dict! { "val" => i * 3 }?;
                table.set_item(key, entry)?;
            }
            let mut acc = 0usize;
            for i in 0..n {
                let key = format!("k_{i}");
                acc += table.at(key).at("val").extract::<usize>()?;
            }
            acc
        }
    };

    println!("total={total}");
    Ok(())
}

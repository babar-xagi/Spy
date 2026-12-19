#[cfg(feature = "embedded")]
pub mod buffer;
pub mod discovery;
pub mod parallel;
pub mod prelude;
pub mod pyo3_compat;
#[cfg(feature = "embedded")]
pub mod runtime;

#[cfg(feature = "embedded")]
pub use pyo3;

#[cfg(feature = "embedded")]
pub use buffer::{buf, buf_slice, SpyArray, SpyBufferElem};
pub use discovery::{
    discover_python_installations, discover_python_priority, PythonInstallation, PythonSource,
};
pub use parallel::{num_threads, par_chunks, par_fill, par_map, par_map3, par_reduce};
pub use pyo3_compat::{
    probe_cpython_c_embedding, select_best_report, verify_pyo3_compatibility, CEmbedProbeResult,
    CompatibilityStatus, Pyo3CompatibilityReport,
};
#[cfg(feature = "embedded")]
pub use runtime::{
    cached_module_names, clear_module_cache, configure_site_packages, eval_module_code,
    extract_record_field, import_module, import_module_uncached, preload_lazy_modules,
    preload_lazy_or_exit, preload_modules, preload_or_exit, unwrap_or_exit, CachedPyAttr,
    CachedPyKwnames, CachedPyStr, GilGuard, LazyPyModule, RuntimeInfo, SpyBinOp, SpyBytes,
    SpyCallable, SpyModule, SpyObject, SpyPathStep, SpyResult, SpyResultExt, SpyRuntime,
    SpySession, SpyToPy,
};

#[cfg(feature = "embedded")]
use std::fmt;
use std::path::PathBuf;
use thiserror::Error;

/// Errors returned by Python discovery, runtime verification, and embedded execution.
#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("Python headers (`Python.h`) are missing for `{python}`")]
    MissingPythonHeaders { python: PathBuf },

    #[error("linkable `libpython` is missing for `{python}`")]
    MissingLibPython { python: PathBuf },

    #[error("CPython C embedding probe failed to compile: {stderr}")]
    ProbeCompileFailed { stderr: String },

    #[error("CPython C embedding probe exited with status {code:?}: {stderr}")]
    ProbeExecutionFailed { code: Option<i32>, stderr: String },

    #[error(
        "failed to import Python module `{module}` using `{python_executable}` (CPython {python_version}): {reason}\nhint: {hint}"
    )]
    ImportFailed {
        module: String,
        python_executable: String,
        python_version: String,
        reason: String,
        hint: String,
    },

    #[error("{}", format_python_exception(.exc_type, .message, .traceback.as_deref()))]
    PythonException {
        exc_type: String,
        message: String,
        traceback: Option<String>,
    },

    #[error(
        "failed to convert Python `{actual_python_type}` into Rust `{expected_rust_type}`: {detail}"
    )]
    ConversionError {
        expected_rust_type: String,
        actual_python_type: String,
        detail: String,
    },

    #[error("I/O error in runtime probe: {0}")]
    Io(#[from] std::io::Error),
}

impl RuntimeError {
    /// Converts a PyO3 `PyErr` into a structured `RuntimeError` while holding the GIL.
    #[cfg(feature = "embedded")]
    pub fn from_py_err(py: pyo3::Python<'_>, err: pyo3::PyErr) -> Self {
        let (exc_type, message, traceback) = runtime::extract_py_err_details(py, err);
        Self::PythonException {
            exc_type,
            message,
            traceback,
        }
    }
}

fn format_python_exception(exc_type: &str, message: &str, traceback: Option<&str>) -> String {
    match traceback {
        Some(tb) => format!("{exc_type}: {message}\n{tb}"),
        None => format!("{exc_type}: {message}"),
    }
}

#[cfg(feature = "embedded")]
impl From<pyo3::PyErr> for RuntimeError {
    fn from(err: pyo3::PyErr) -> Self {
        SpyRuntime::with_gil(|py| RuntimeError::from_py_err(py, err))
    }
}

#[cfg(feature = "embedded")]
impl From<pyo3::CastError<'_, '_>> for RuntimeError {
    fn from(err: pyo3::CastError<'_, '_>) -> Self {
        Self::PythonException {
            exc_type: "TypeError".to_owned(),
            message: err.to_string(),
            traceback: None,
        }
    }
}

#[cfg(feature = "embedded")]
impl From<fmt::Error> for RuntimeError {
    fn from(err: fmt::Error) -> Self {
        Self::PythonException {
            exc_type: "FormatError".to_owned(),
            message: err.to_string(),
            traceback: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn fake_python(
        major: u32,
        minor: u32,
        is_prerelease: bool,
        has_python_h: bool,
        has_lib: bool,
    ) -> PythonInstallation {
        PythonInstallation {
            source: PythonSource::Path,
            invoked_path: PathBuf::from("/usr/bin/python3"),
            executable: PathBuf::from(format!("/usr/bin/python{major}.{minor}")),
            major,
            minor,
            patch: 0,
            is_prerelease,
            version_text: format!("{major}.{minor}.0"),
            is_venv: false,
            prefix: Some(PathBuf::from("/usr")),
            site_packages: Vec::new(),
            include_dir: Some(PathBuf::from("/usr/include/python")),
            lib_dir: Some(PathBuf::from("/usr/lib")),
            lib_pl: None,
            ld_library: Some(format!("libpython{major}.{minor}.so")),
            shared_enabled: true,
            has_python_h,
            linkable_libpython: has_lib
                .then(|| PathBuf::from(format!("/usr/lib/libpython{major}.{minor}.so"))),
            runtime_libpython: None,
        }
    }

    #[test]
    fn prefers_stable_over_prerelease_and_headers_for_same_status() {
        let cc = Path::new("/usr/bin/gcc");
        let alpha_316 = verify_pyo3_compatibility(&fake_python(3, 16, true, true, true), Some(cc));
        let stable_315 = verify_pyo3_compatibility(&fake_python(3, 15, false, true, true), Some(cc));
        let stable_314_no_h =
            verify_pyo3_compatibility(&fake_python(3, 14, false, false, true), Some(cc));
        let missing_lib =
            verify_pyo3_compatibility(&fake_python(3, 14, false, false, false), Some(cc));

        assert_eq!(alpha_316.status, CompatibilityStatus::ReadyWithForwardCompat);
        assert_eq!(stable_315.status, CompatibilityStatus::Ready);
        assert_eq!(stable_314_no_h.status, CompatibilityStatus::Ready);
        assert_eq!(missing_lib.status, CompatibilityStatus::MissingPrerequisites);

        let reports = vec![missing_lib, alpha_316, stable_314_no_h, stable_315];
        let best = select_best_report(&reports).unwrap();
        assert_eq!(best.python.minor, 15);
    }

    #[cfg(feature = "embedded")]
    #[test]
    fn initializes_python_imports_modules_and_caches_handles() {
        clear_module_cache();
        let info = SpyRuntime::initialize().expect("CPython should initialize");
        assert!(SpyRuntime::is_initialized());
        assert!(info.version.starts_with('3'));

        let math = import_module("math").expect("math module should import");
        let sqrt: f64 = math.call("sqrt", (25,)).expect("sqrt(25) should succeed");
        assert!((sqrt - 5.0).abs() < f64::EPSILON);

        let pi: f64 = math.attr("pi").expect("math.pi should extract");
        assert!((pi - std::f64::consts::PI).abs() < 1e-12);

        let math_again = import_module("math").expect("cached import should succeed");
        assert_eq!(math_again.name(), "math");
        assert!(cached_module_names().contains(&"math".to_owned()));
    }

    #[cfg(feature = "embedded")]
    #[test]
    fn instantiates_classes_handles_objects_and_exceptions() {
        let collections = import_module("collections").expect("collections should import");
        let counter = collections
            .instantiate("Counter", (vec!["apple", "banana", "apple"],))
            .expect("Counter instantiation should work");
        let count_apple: usize = counter
            .call_method("get", ("apple", 0))
            .expect("Counter.get should work");
        assert_eq!(count_apple, 2);

        let mod_code = c"
class Greeter:
    def __init__(self, prefix):
        self.prefix = prefix
    def greet(self, name):
        if not name:
            raise ValueError('name cannot be empty')
        return f'{self.prefix}, {name}!'
";
        let test_mod = eval_module_code(mod_code, c"greeter.py", "spy_test_greeter")
            .expect("inline Python class module should evaluate");
        let greeter = test_mod
            .instantiate("Greeter", ("Hello",))
            .expect("Greeter should instantiate");
        assert_eq!(greeter.get_attr::<String>("prefix").unwrap(), "Hello");
        greeter.set_attr("prefix", "Hi").unwrap();
        let msg: String = greeter.call_method("greet", ("SPY",)).unwrap();
        assert_eq!(msg, "Hi, SPY!");

        let err = greeter
            .call_method::<_, String>("greet", ("",))
            .expect_err("empty name should raise Python ValueError");
        match err {
            RuntimeError::PythonException {
                exc_type, message, ..
            } => {
                assert_eq!(exc_type, "ValueError");
                assert!(message.contains("name cannot be empty"));
            }
            other => panic!("expected PythonException, got {other:?}"),
        }
    }

    #[cfg(feature = "embedded")]
    #[test]
    fn phase3_object_system_chaining_macros_and_session() {
        use pyo3::prelude::*;

        static MATH: LazyPyModule = LazyPyModule::new("math");
        preload_lazy_modules(&[&MATH]).expect("lazy preload should succeed");

        let sqrt_fn = MATH.bind_fn("sqrt").expect("bind_fn should succeed");
        let r: f64 = sqrt_fn.call((81.0,)).expect("callable should run");
        assert!((r - 9.0).abs() < 1e-12);

        let scores = py_list![10, 20, 30, 40].expect("py_list! should construct list");
        assert_eq!(scores.len().unwrap(), 4);
        assert!(scores.contains(30).unwrap());

        let sliced = scores.slice(Some(1), Some(3), None).unwrap();
        assert_eq!(sliced.to_vec::<i64>().unwrap(), vec![20, 30]);

        let payload = py_dict! {
            "engine" => "SPY",
            "scores" => scores,
            "nested" => py_dict! { "ok" => true }.unwrap(),
        }
        .expect("py_dict! should construct nested dict");

        assert_eq!(payload.at("engine").as_string().unwrap(), "SPY");
        assert_eq!(
            payload
                .navigate(&[SpyPathStep::Key("scores"), SpyPathStep::Index(2)])
                .as_i64()
                .unwrap(),
            30
        );
        assert!(payload.at("nested").at("ok").as_bool().unwrap());

        payload.set_item("extra", 99).unwrap();
        assert_eq!(payload.at_as::<_, i64>("extra").unwrap(), 99);
        payload.del_item("extra").unwrap();
        assert!(!payload.contains("extra").unwrap());

        let missing = payload.at("nonexistent").expect_err("missing key should raise KeyError");
        assert!(matches!(
            missing,
            RuntimeError::PythonException { ref exc_type, .. } if exc_type == "KeyError"
        ));

        let sum = SpyRuntime::session(|s| {
            let d = s.dict();
            d.set_item("x", 15)?;
            d.set_item("y", 27)?;
            let x: i64 = d.get_item("x")?.unwrap().extract()?;
            let y: i64 = d.get_item("y")?.unwrap().extract()?;
            Ok(x + y)
        })
        .expect("SpySession should succeed");
        assert_eq!(sum, 42);
    }

    #[cfg(feature = "embedded")]
    #[test]
    fn formats_actionable_import_errors_and_supports_gil_detach() {
        let err = import_module("spy_definitely_nonexistent_module_12345")
            .expect_err("missing module should return ImportFailed");
        let text = err.to_string();
        assert!(text.contains("spy_definitely_nonexistent_module_12345"));
        assert!(text.contains("hint:"));

        let total = SpyRuntime::with_gil(|py| {
            SpyRuntime::detach(py, || (0u64..1000).sum::<u64>())
        });
        assert_eq!(total, 499_500);
    }

    #[cfg(feature = "embedded")]
    #[test]
    fn phase5_session_builders_borrow_conversions_slices_and_kwargs() {
        use std::collections::{BTreeMap, HashMap};

        static JSON: LazyPyModule = LazyPyModule::new("json");
        let name = String::from("SPY");
        let nums = vec![10i64, 20, 30, 40, 50];
        let mut map = HashMap::new();
        map.insert("a", 1i64);
        let mut btree = BTreeMap::new();
        btree.insert("k", 2i64);
        let opt_some: Option<i64> = Some(7);
        let opt_none: Option<i64> = None;

        let (reversed, json_str, negated, not_false): (Vec<i64>, String, i64, bool) =
            SpyRuntime::session(|s| {
                // Borrow-safe conversions leave Rust variables usable afterward
                let py_nums = s.val(&nums)?;
                let py_rev = s.slice(&py_nums, None, None, Some(s.val(&(-1i64))?))?;
                let rev: Vec<i64> = s.extract(py_rev)?;

                let py_dict = s.make_dict(&[
                    (s.val(&"name")?, s.val(&name)?),
                    (s.val(&"map")?, s.val(&map)?),
                    (s.val(&"btree")?, s.val(&btree)?),
                    (s.val(&"some")?, s.val(&opt_some)?),
                    (s.val(&"none")?, s.val(&opt_none)?),
                    (s.val(&"tup")?, s.make_tuple(&[s.val(&1i64)?, s.val(&"x")?])?),
                ])?;
                let json_mod = s.val(&JSON)?;
                let dumped = s.call_method(
                    &json_mod,
                    "dumps",
                    &[py_dict],
                    &[("sort_keys", s.val(&true)?), ("indent", s.val(&0i64)?)],
                )?;
                let dumped_s: String = s.extract(dumped)?;

                let neg_val = s.unary_neg(&s.val(&42i64)?)?;
                let neg_i: i64 = s.extract(neg_val)?;
                let not_val = s.unary_not(&s.val(&false)?)?;
                let not_b: bool = s.extract(not_val)?;

                Ok((rev, dumped_s, neg_i, not_b))
            })
            .expect("phase5 session operations should succeed");

        // Confirm original Rust values were borrowed, never moved
        assert_eq!(name, "SPY");
        assert_eq!(nums.len(), 5);
        assert_eq!(reversed, vec![50, 40, 30, 20, 10]);
        assert!(json_str.contains("\"name\": \"SPY\""));
        assert!(json_str.contains("\"none\": null"));
        assert_eq!(negated, -42);
        assert!(not_false);
    }

    #[cfg(feature = "embedded")]
    #[test]
    fn phase6_bidirectional_interop_bytes_tuples_records_and_errors() {
        use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

        #[derive(Debug, PartialEq)]
        struct Metric {
            label: String,
            count: i32,
            values: Vec<f64>,
            note: Option<String>,
        }
        crate::impl_spy_record!(Metric {
            label: String,
            count: i32,
            values: Vec<f64>,
            note: Option<String>,
        });

        let tup = crate::py_tuple!(10i32, "hi", true).expect("py_tuple! should build 3-tuple");
        let (a, b, c): (i32, String, bool) = tup.to_tuple3().unwrap();
        assert_eq!((a, b.as_str(), c), (10, "hi", true));
        assert_eq!(i32::try_from(&tup.at(0).unwrap()).unwrap(), 10);
        assert_eq!(tup.at(0).as_i32().unwrap(), 10);
        assert_eq!(tup.at(0).as_u64().unwrap(), 10);
        assert_eq!(tup.at(0).as_usize().unwrap(), 10);

        let py_bytes = SpyObject::from_bytes(b"\x01\x02SPY");
        assert_eq!(py_bytes.to_bytes().unwrap(), b"\x01\x02SPY");
        let extracted_bytes: SpyBytes = py_bytes.extract().unwrap();
        assert_eq!(extracted_bytes.as_slice(), b"\x01\x02SPY");

        let dict = crate::py_dict! {
            "a" => 1i64,
            "b" => 2i64,
        }
        .unwrap();
        assert_eq!(dict.keys().unwrap().len(), 2);
        assert_eq!(dict.values().unwrap().len(), 2);
        assert_eq!(dict.items().unwrap().len(), 2);
        let btree: BTreeMap<String, i64> = dict.to_btreemap().unwrap();
        assert_eq!(btree.get("a"), Some(&1));
        let map_objs: HashMap<String, SpyObject> = dict.extract().unwrap();
        assert_eq!(map_objs["b"].as_i64().unwrap(), 2);

        let list = crate::py_list![3i64, 1i64, 3i64, 2i64].unwrap();
        let hset: HashSet<i64> = list.to_hashset().unwrap();
        let bset: BTreeSet<i64> = list.to_btreeset().unwrap();
        assert_eq!(hset.len(), 3);
        assert_eq!(bset.into_iter().collect::<Vec<_>>(), vec![1, 2, 3]);
        let collected: Vec<i64> = (&list).into_iter().map(|o| o.as_i64().unwrap()).collect();
        assert_eq!(collected, vec![3, 1, 3, 2]);

        let none_obj = SpyObject::none();
        assert_eq!(none_obj.as_option::<i64>().unwrap(), None);

        // Round-trip custom struct via `impl_spy_record!`
        let m = Metric {
            label: "latency".to_owned(),
            count: 5,
            values: vec![1.25, 2.5],
            note: Some("ok".to_owned()),
        };
        let py_m = SpyObject::from_rust(&m).unwrap();
        let restored: Metric = py_m.extract().unwrap();
        assert_eq!(restored, m);

        // Structured `ConversionError` on Python -> Rust mismatch
        let bad_err = SpyObject::from_rust("not_a_float")
            .unwrap()
            .as_f32()
            .expect_err("str -> f32 should return ConversionError");
        match bad_err {
            RuntimeError::ConversionError {
                expected_rust_type,
                actual_python_type,
                ..
            } => {
                assert_eq!(expected_rust_type, "f32");
                assert_eq!(actual_python_type, "str");
            }
            other => panic!("expected ConversionError, got {other:?}"),
        }
    }
}

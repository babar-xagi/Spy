use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::convert::Infallible;
use std::env;
use std::fmt;
use std::fs;
use std::hash::{BuildHasher, Hash};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};

use pyo3::basic::CompareOp;
use pyo3::buffer::Element;
use pyo3::call::PyCallArgs;
use pyo3::conversion::FromPyObjectOwned;
use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyAny, PyBytes, PyDict, PyList, PyModule, PySet, PySlice, PyString, PyTuple};
use pyo3::BoundObject;

use crate::buffer::try_extract_vec_buffer;
use crate::RuntimeError;

/// Convenience result alias for SPY Python runtime operations.
pub type SpyResult<T> = Result<T, RuntimeError>;

/// Metadata about the active embedded CPython interpreter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeInfo {
    pub version: String,
    pub executable: String,
}

static MODULE_CACHE: OnceLock<Mutex<HashMap<String, Py<PyModule>>>> = OnceLock::new();
static BAKED_SITE_PACKAGES: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();
static RUNTIME_ENV_INIT: Once = Once::new();
static PYTHON_READY: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Tracks active nested `SpyRuntime::with_gil` / `GilGuard` depth on this OS thread so
    /// re-entrant calls execute `Python::assume_attached()` with zero C-API overhead.
    static GIL_DEPTH: Cell<usize> = const { Cell::new(0) };
}

fn cache() -> &'static Mutex<HashMap<String, Py<PyModule>>> {
    MODULE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn baked_site_dirs() -> &'static Mutex<Vec<PathBuf>> {
    BAKED_SITE_PACKAGES.get_or_init(|| Mutex::new(Vec::new()))
}

/// Returns `true` if `PYTHON_READY` is set without hitting `Once` or C-API on the hot path.
#[inline(always)]
fn ensure_python_initialized() {
    if !PYTHON_READY.load(Ordering::Acquire) {
        init_python_slow();
    }
}

#[cold]
#[inline(never)]
fn init_python_slow() {
    RUNTIME_ENV_INIT.call_once(|| {
        // When SPY owns CPython initialization, boot via PEP 587 `PyConfig` with `site_import = 0`
        // (skipping the unused `site.py` / `os` / `_sitebuiltins` import, ~5 ms saved on startup).
        // Virtualenv `site-packages` are injected immediately below, running `site.addsitedir`
        // only when a `.pth` file is actually present.
        let mut initialized_by_spy = false;
        // SAFETY: `Py_IsInitialized` is safe to query at any time.
        if unsafe { ffi::Py_IsInitialized() == 0 } {
            unsafe {
                let mut config: ffi::PyConfig = std::mem::zeroed();
                ffi::PyConfig_InitPythonConfig(&mut config);
                config.site_import = 0;
                config.user_site_directory = 0;
                config.parse_argv = 0;
                let status = ffi::Py_InitializeFromConfig(&config);
                ffi::PyConfig_Clear(&mut config);
                if ffi::PyStatus_Exception(status) == 0 {
                    // Release the initial main-thread GIL so subsequent `Python::attach` matches
                    // PyO3's detached-by-default contract.
                    let _ = ffi::PyEval_SaveThread();
                    initialized_by_spy = true;
                }
            }
        }
        let _ = initialized_by_spy;
        Python::initialize();
        Python::attach(apply_all_site_packages);
        PYTHON_READY.store(true, Ordering::Release);
    });
}

/// Registers additional Python `site-packages` directories (such as a virtualenv detected at
/// build time) for the embedded CPython interpreter.
///
/// Deferred until CPython actually initializes, so `--lazy` binaries on pure-Rust paths never
/// pay interpreter startup latency or RAM.
pub fn configure_site_packages(dirs: &[&str]) {
    if dirs.is_empty() {
        return;
    }
    let mut newly_added = Vec::new();
    {
        let mut guard = baked_site_dirs().lock().unwrap_or_else(|e| e.into_inner());
        for dir in dirs {
            let path = PathBuf::from(dir);
            if !guard.contains(&path) {
                guard.push(path.clone());
                newly_added.push(path);
            }
        }
    }
    if PYTHON_READY.load(Ordering::Acquire) && !newly_added.is_empty() {
        Python::attach(|py| {
            for path in &newly_added {
                if path.is_dir() {
                    add_site_package_dir(py, path);
                }
            }
        });
    }
}

fn apply_all_site_packages(py: Python<'_>) {
    let mut dirs: Vec<PathBuf> = Vec::new();

    if let Some(raw) = env::var_os("SPY_SITE_PACKAGES") {
        for p in env::split_paths(&raw) {
            if p.is_dir() && !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }

    let mut env_roots: Vec<PathBuf> = Vec::new();
    if let Some(venv) = env::var_os("VIRTUAL_ENV") {
        env_roots.push(PathBuf::from(venv));
    }
    if let Some(conda) = env::var_os("CONDA_PREFIX") {
        env_roots.push(PathBuf::from(conda));
    }
    if let Some(pyo3_py) = env::var_os("PYO3_PYTHON") {
        let p = PathBuf::from(pyo3_py);
        if let Some(root) = p.parent().and_then(Path::parent)
            && root.join("pyvenv.cfg").is_file()
        {
            env_roots.push(root.to_path_buf());
        }
    }

    // Only import `sys` to query `version_info` when an active venv/conda env var is present.
    if !env_roots.is_empty()
        && let Some(minor_tag) = detect_embedded_minor_tag(py)
    {
        for root in env_roots {
            for candidate in [
                root.join("lib")
                    .join(format!("python{minor_tag}"))
                    .join("site-packages"),
                root.join("lib64")
                    .join(format!("python{minor_tag}"))
                    .join("site-packages"),
                root.join("Lib").join("site-packages"),
            ] {
                if candidate.is_dir() && !dirs.contains(&candidate) {
                    dirs.push(candidate);
                }
            }
        }
    }

    if let Some(baked) = BAKED_SITE_PACKAGES.get() {
        let guard = baked.lock().unwrap_or_else(|e| e.into_inner());
        for p in guard.iter() {
            if p.is_dir() && !dirs.contains(p) {
                dirs.push(p.clone());
            }
        }
    }

    for dir in dirs {
        add_site_package_dir(py, &dir);
    }
}

fn dir_has_pth_files(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        if entry
            .path()
            .extension()
            .is_some_and(|ext| ext == "pth")
        {
            return true;
        }
    }
    false
}

fn detect_embedded_minor_tag(py: Python<'_>) -> Option<String> {
    let sys = PyModule::import(py, "sys").ok()?;
    let vi = sys.getattr("version_info").ok()?;
    let major: u32 = vi.getattr("major").ok()?.extract().ok()?;
    let minor: u32 = vi.getattr("minor").ok()?.extract().ok()?;
    Some(format!("{major}.{minor}"))
}

fn add_site_package_dir(py: Python<'_>, dir: &Path) {
    let Some(dir_str) = dir.to_str() else {
        return;
    };
    // Fast path: skip importing Python's `site` module (~4.6 ms) when no `.pth` files exist.
    if dir_has_pth_files(dir)
        && let Ok(site) = PyModule::import(py, "site")
    {
        let _ = site.call_method1("addsitedir", (dir_str,));
    }
    // Insert directly into `sys.path` via C-API without importing `sys` by name.
    // SAFETY: GIL is held; `PySys_GetObject("path")` returns a borrowed reference to the list.
    unsafe {
        let sys_path = ffi::PySys_GetObject(c"path".as_ptr());
        if sys_path.is_null() || ffi::PyList_Check(sys_path) == 0 {
            return;
        }
        let py_dir = PyString::new(py, dir_str);
        if ffi::PyList_GET_SIZE(sys_path) > 0 {
            let first = ffi::PyList_GET_ITEM(sys_path, 0);
            if !first.is_null()
                && ffi::PyObject_RichCompareBool(first, py_dir.as_ptr(), ffi::Py_EQ) == 1
            {
                return;
            }
        }
        let _ = ffi::PyList_Insert(sys_path, 0, py_dir.as_ptr());
    }
}

/// RAII guard holding the Python GIL for a lexical scope without breaking Rust `return`,
/// `break`, `continue`, or `?`.
///
/// While a `GilGuard` is live on the current thread, nested [`SpyRuntime::with_gil`] and
/// [`SpyRuntime::session`] calls skip `PyGILState_Ensure`/`PyGILState_Release` completely
/// via a thread-local depth counter (`Python::assume_attached()`).
pub struct GilGuard {
    state: Option<ffi::PyGILState_STATE>,
}

impl GilGuard {
    /// Acquires the GIL (initializing CPython first if needed) for the current scope.
    #[inline]
    pub fn acquire() -> Self {
        let nested = GIL_DEPTH.with(|d| {
            let cur = d.get();
            if cur > 0 {
                d.set(cur + 1);
                true
            } else {
                false
            }
        });
        if nested {
            return Self { state: None };
        }
        ensure_python_initialized();
        // SAFETY: CPython is initialized and the matching `PyGILState_Release` runs in `Drop`.
        let state = unsafe { ffi::PyGILState_Ensure() };
        GIL_DEPTH.with(|d| d.set(1));
        Self { state: Some(state) }
    }
}

impl Drop for GilGuard {
    #[inline]
    fn drop(&mut self) {
        GIL_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        if let Some(state) = self.state.take() {
            // SAFETY: pairs 1:1 with `PyGILState_Ensure` on the same OS thread.
            unsafe { ffi::PyGILState_Release(state) };
        }
    }
}

/// Interned Python string cache (zero per-call allocation or hashing after first use).
pub struct CachedPyStr {
    cached: PyOnceLock<Py<PyString>>,
}

impl CachedPyStr {
    /// Creates an empty compile-time interned string cache slot.
    pub const fn new() -> Self {
        Self {
            cached: PyOnceLock::new(),
        }
    }

    /// Returns the interned `Py<PyString>` for `value`, initializing and interning once.
    #[inline]
    pub fn get<'a, 'py>(&'a self, py: Python<'py>, value: &str) -> &'a Bound<'py, PyString> {
        let py_str = self.cached.get_or_init(py, || {
            let s = PyString::new(py, value);
            let mut ptr = s.into_ptr();
            // SAFETY: `ptr` is an owned non-null `PyUnicodeObject` while GIL is held;
            // `PyUnicode_InternInPlace` consumes/updates it in place.
            unsafe {
                ffi::PyUnicode_InternInPlace(&mut ptr);
                Bound::from_owned_ptr(py, ptr)
                    .cast_into_unchecked::<PyString>()
                    .unbind()
            }
        });
        py_str.bind(py)
    }
}

impl Default for CachedPyStr {
    fn default() -> Self {
        Self::new()
    }
}

/// Inline lock-free attribute/callable cache for `static LazyPyModule` call sites
/// (e.g. `math.sqrt`, `np.arange`, `pd.DataFrame`, `pl.col`).
pub struct CachedPyAttr {
    cached: PyOnceLock<Py<PyAny>>,
}

impl CachedPyAttr {
    /// Creates an empty compile-time inline attribute cache slot.
    pub const fn new() -> Self {
        Self {
            cached: PyOnceLock::new(),
        }
    }

    /// Resolves `module.attr_name` once and returns the cached GIL-bound reference thereafter.
    #[inline]
    pub fn get<'a, 'py>(
        &'a self,
        py: Python<'py>,
        module: &LazyPyModule,
        attr_name: &str,
    ) -> SpyResult<&'a Bound<'py, PyAny>> {
        let obj = self.cached.get_or_try_init(py, || {
            let m = module.bind(py)?;
            let attr = m
                .getattr(attr_name)
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
            Ok::<_, RuntimeError>(attr.unbind())
        })?;
        Ok(obj.bind(py))
    }
}

impl Default for CachedPyAttr {
    fn default() -> Self {
        Self::new()
    }
}

/// Inline cache for a PEP 590 vectorcall `kwnames` tuple of interned keyword argument strings.
pub struct CachedPyKwnames {
    cached: PyOnceLock<Py<PyTuple>>,
}

impl CachedPyKwnames {
    /// Creates an empty compile-time keyword-names tuple cache slot.
    pub const fn new() -> Self {
        Self {
            cached: PyOnceLock::new(),
        }
    }

    /// Returns the cached tuple of interned keyword names.
    #[inline]
    pub fn get<'a, 'py>(&'a self, py: Python<'py>, names: &[&str]) -> &'a Bound<'py, PyTuple> {
        let tup = self.cached.get_or_init(py, || {
            // SAFETY: every slot `0..names.len()` is initialized with an owned interned `PyString`.
            unsafe {
                let t = ffi::PyTuple_New(names.len() as ffi::Py_ssize_t);
                assert!(!t.is_null(), "PyTuple_New failed for kwnames");
                for (i, &name) in names.iter().enumerate() {
                    let mut p = PyString::new(py, name).into_ptr();
                    ffi::PyUnicode_InternInPlace(&mut p);
                    ffi::PyTuple_SET_ITEM(t, i as ffi::Py_ssize_t, p);
                }
                Bound::from_owned_ptr(py, t)
                    .cast_into_unchecked::<PyTuple>()
                    .unbind()
            }
        });
        tup.bind(py)
    }
}

impl Default for CachedPyKwnames {
    fn default() -> Self {
        Self::new()
    }
}

/// Strongly typed Python binary operator tag avoiding string dispatch on hot paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpyBinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[inline]
fn vectorcall_callable<'py>(
    py: Python<'py>,
    callable_ptr: *mut ffi::PyObject,
    args: &[Bound<'py, PyAny>],
    nargs: usize,
    kwnames_ptr: *mut ffi::PyObject,
) -> SpyResult<Bound<'py, PyAny>> {
    const STACK_CAP: usize = 16;
    let total = args.len();
    // SAFETY: GIL is held; all `Bound` pointers remain valid for the duration of the call.
    let res = if total <= STACK_CAP {
        let mut stack = [ptr::null_mut::<ffi::PyObject>(); STACK_CAP];
        for (i, a) in args.iter().enumerate() {
            stack[i] = a.as_ptr();
        }
        unsafe { ffi::PyObject_Vectorcall(callable_ptr, stack.as_ptr(), nargs, kwnames_ptr) }
    } else {
        let heap: Vec<*mut ffi::PyObject> = args.iter().map(Bound::as_ptr).collect();
        unsafe { ffi::PyObject_Vectorcall(callable_ptr, heap.as_ptr(), nargs, kwnames_ptr) }
    };
    if res.is_null() {
        Err(RuntimeError::from_py_err(py, PyErr::fetch(py)))
    } else {
        Ok(unsafe { Bound::from_owned_ptr(py, res) })
    }
}

#[inline]
fn vectorcall_method<'py>(
    py: Python<'py>,
    name_ptr: *mut ffi::PyObject,
    self_ptr: *mut ffi::PyObject,
    args: &[Bound<'py, PyAny>],
    nargs: usize,
    kwnames_ptr: *mut ffi::PyObject,
) -> SpyResult<Bound<'py, PyAny>> {
    const STACK_CAP: usize = 16;
    let total = args.len() + 1;
    let nargsf = nargs + 1;
    // SAFETY: GIL is held; `args_buf[0]` is `self_ptr` and `args_buf[1..]` are borrowed `Bound`s.
    let res = if total <= STACK_CAP {
        let mut stack = [ptr::null_mut::<ffi::PyObject>(); STACK_CAP];
        stack[0] = self_ptr;
        for (i, a) in args.iter().enumerate() {
            stack[i + 1] = a.as_ptr();
        }
        unsafe { ffi::PyObject_VectorcallMethod(name_ptr, stack.as_ptr(), nargsf, kwnames_ptr) }
    } else {
        let mut heap = Vec::with_capacity(total);
        heap.push(self_ptr);
        heap.extend(args.iter().map(Bound::as_ptr));
        unsafe { ffi::PyObject_VectorcallMethod(name_ptr, heap.as_ptr(), nargsf, kwnames_ptr) }
    };
    if res.is_null() {
        Err(RuntimeError::from_py_err(py, PyErr::fetch(py)))
    } else {
        Ok(unsafe { Bound::from_owned_ptr(py, res) })
    }
}

struct DepthBump;
impl Drop for DepthBump {
    #[inline(always)]
    fn drop(&mut self) {
        GIL_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

struct DepthSuspend(usize);
impl Drop for DepthSuspend {
    #[inline(always)]
    fn drop(&mut self) {
        GIL_DEPTH.with(|d| d.set(self.0));
    }
}

/// Core CPython lifecycle and GIL controller backed by PyO3.
pub struct SpyRuntime;

impl SpyRuntime {
    /// Ensures the embedded CPython interpreter is initialized and returns runtime info.
    pub fn initialize() -> SpyResult<RuntimeInfo> {
        ensure_python_initialized();
        Self::try_with_gil(|py| {
            let sys = PyModule::import(py, "sys")?;
            let version: String = sys.getattr("version")?.extract()?;
            let executable: String = sys.getattr("executable")?.extract()?;
            Ok(RuntimeInfo {
                version,
                executable,
            })
        })
    }

    /// Returns `true` if CPython is currently initialized in this process.
    pub fn is_initialized() -> bool {
        // SAFETY: `Py_IsInitialized` is safe to call at any point in CPython's lifecycle.
        unsafe { pyo3::ffi::Py_IsInitialized() != 0 }
    }

    /// Attaches to the Python GIL for the duration of `f`.
    ///
    /// When the calling thread is already attached via an outer `with_gil`, `session`, or
    /// [`GilGuard`], this executes `Python::assume_attached()` with zero C-API overhead.
    #[inline(always)]
    pub fn with_gil<F, R>(f: F) -> R
    where
        F: for<'py> FnOnce(Python<'py>) -> R,
    {
        let already_attached = GIL_DEPTH.with(|d| {
            let cur = d.get();
            if cur > 0 {
                d.set(cur + 1);
                true
            } else {
                false
            }
        });
        if already_attached {
            let _bump = DepthBump;
            // SAFETY: `GIL_DEPTH > 0` guarantees this thread currently owns the GIL.
            let py = unsafe { Python::assume_attached() };
            return f(py);
        }
        Self::with_gil_outer(f)
    }

    #[inline]
    fn with_gil_outer<F, R>(f: F) -> R
    where
        F: for<'py> FnOnce(Python<'py>) -> R,
    {
        ensure_python_initialized();
        Python::attach(|py| {
            GIL_DEPTH.with(|d| d.set(1));
            let _bump = DepthBump;
            f(py)
        })
    }

    /// Attaches to the Python GIL and translates any `PyErr` into `RuntimeError`.
    #[inline(always)]
    pub fn try_with_gil<F, R>(f: F) -> SpyResult<R>
    where
        F: for<'py> FnOnce(Python<'py>) -> PyResult<R>,
    {
        Self::with_gil(|py| f(py).map_err(|err| RuntimeError::from_py_err(py, err)))
    }

    /// Executes a batched [`SpySession`] holding the GIL once for multiple Python operations.
    #[inline(always)]
    pub fn session<F, R>(f: F) -> SpyResult<R>
    where
        F: for<'py> FnOnce(SpySession<'py>) -> SpyResult<R>,
    {
        Self::with_gil(|py| f(SpySession { py }))
    }

    /// Releases the GIL while running CPU-bound native Rust code.
    #[inline]
    pub fn detach<F, R>(py: Python<'_>, f: F) -> R
    where
        F: pyo3::marker::Ungil + FnOnce() -> R,
        R: pyo3::marker::Ungil,
    {
        let prev = GIL_DEPTH.with(|d| d.replace(0));
        let _restore = DepthSuspend(prev);
        py.detach(f)
    }
}

/// Active single-GIL session for zero-overhead batched Python object operations.
#[derive(Clone, Copy)]
pub struct SpySession<'py> {
    py: Python<'py>,
}

impl<'py> SpySession<'py> {
    /// Returns the underlying PyO3 GIL token.
    #[inline]
    pub fn py(self) -> Python<'py> {
        self.py
    }

    /// Creates a new empty Python `dict` bound to this GIL session.
    #[inline]
    pub fn dict(self) -> Bound<'py, PyDict> {
        PyDict::new(self.py)
    }

    /// Creates a new empty Python `list` bound to this GIL session.
    #[inline]
    pub fn list(self) -> Bound<'py, PyList> {
        PyList::empty(self.py)
    }

    /// Imports a Python module inside the active GIL session.
    pub fn import(self, module_name: &str) -> SpyResult<Bound<'py, PyModule>> {
        PyModule::import(self.py, module_name)
            .map_err(|err| build_import_error(self.py, module_name, err))
    }

    /// Resolves a [`LazyPyModule`] directly to a GIL-bound `&Bound<'py, PyModule>`.
    #[inline]
    pub fn bind_lazy<'a>(self, lazy: &'a LazyPyModule) -> SpyResult<&'a Bound<'py, PyModule>> {
        lazy.bind(self.py)
    }

    /// Converts a Rust value into a GIL-bound Python object.
    pub fn to_py<T>(self, value: T) -> SpyResult<Bound<'py, PyAny>>
    where
        T: IntoPyObject<'py>,
    {
        pyo3::IntoPyObjectExt::into_bound_py_any(value, self.py)
            .map_err(|err| RuntimeError::from_py_err(self.py, err))
    }

    /// Borrow-converts any [`SpyToPy`] Rust or SPY value into a GIL-bound Python object
    /// without moving the source binding.
    #[inline]
    pub fn val<T: SpyToPy + ?Sized>(self, value: &T) -> SpyResult<Bound<'py, PyAny>> {
        value.to_spy_py(self.py)
    }

    /// Returns a GIL-bound Python `None`.
    #[inline]
    pub fn none(self) -> Bound<'py, PyAny> {
        self.py.None().into_bound(self.py)
    }

    /// Builds a Python `list` from a slice of GIL-bound Python objects.
    #[inline]
    pub fn make_list(self, items: &[Bound<'py, PyAny>]) -> SpyResult<Bound<'py, PyAny>> {
        let list = PyList::new(self.py, items)
            .map_err(|err| RuntimeError::from_py_err(self.py, err))?;
        Ok(list.into_any())
    }

    /// Builds a Python `tuple` from a slice of GIL-bound Python objects.
    #[inline]
    pub fn make_tuple(self, items: &[Bound<'py, PyAny>]) -> SpyResult<Bound<'py, PyAny>> {
        let tuple = PyTuple::new(self.py, items)
            .map_err(|err| RuntimeError::from_py_err(self.py, err))?;
        Ok(tuple.into_any())
    }

    /// Builds a Python `dict` from key-value pairs of GIL-bound Python objects.
    #[inline]
    pub fn make_dict(
        self,
        entries: &[(Bound<'py, PyAny>, Bound<'py, PyAny>)],
    ) -> SpyResult<Bound<'py, PyAny>> {
        let dict = PyDict::new(self.py);
        for (k, v) in entries {
            dict.set_item(k, v)
                .map_err(|err| RuntimeError::from_py_err(self.py, err))?;
        }
        Ok(dict.into_any())
    }

    /// Reads attribute `obj.name`.
    #[inline]
    pub fn getattr(self, obj: &Bound<'py, PyAny>, name: &str) -> SpyResult<Bound<'py, PyAny>> {
        obj.getattr(name)
            .map_err(|err| RuntimeError::from_py_err(self.py, err))
    }

    /// Sets attribute `obj.name = value`.
    #[inline]
    pub fn setattr(
        self,
        obj: &Bound<'py, PyAny>,
        name: &str,
        value: Bound<'py, PyAny>,
    ) -> SpyResult<()> {
        obj.setattr(name, value)
            .map_err(|err| RuntimeError::from_py_err(self.py, err))
    }

    /// Reads subscript `obj[key]`.
    #[inline]
    pub fn get_item(
        self,
        obj: &Bound<'py, PyAny>,
        key: Bound<'py, PyAny>,
    ) -> SpyResult<Bound<'py, PyAny>> {
        obj.get_item(key)
            .map_err(|err| RuntimeError::from_py_err(self.py, err))
    }

    /// Assigns subscript `obj[key] = value`.
    #[inline]
    pub fn set_item(
        self,
        obj: &Bound<'py, PyAny>,
        key: Bound<'py, PyAny>,
        value: Bound<'py, PyAny>,
    ) -> SpyResult<()> {
        obj.set_item(key, value)
            .map_err(|err| RuntimeError::from_py_err(self.py, err))
    }

    /// Constructs a Python `slice(start, stop, step)` object directly via CPython's
    /// `PySlice_New` (supporting both integers and Pandas `.loc` string/timestamp labels
    /// with zero `builtins` import or lookup).
    #[inline]
    pub fn make_slice(
        self,
        start: Option<Bound<'py, PyAny>>,
        stop: Option<Bound<'py, PyAny>>,
        step: Option<Bound<'py, PyAny>>,
    ) -> SpyResult<Bound<'py, PyAny>> {
        let s_ptr = start.as_ref().map_or(ptr::null_mut(), Bound::as_ptr);
        let e_ptr = stop.as_ref().map_or(ptr::null_mut(), Bound::as_ptr);
        let st_ptr = step.as_ref().map_or(ptr::null_mut(), Bound::as_ptr);
        // SAFETY: GIL is held; `PySlice_New` accepts NULL for omitted `None` bounds.
        let slice_ptr = unsafe { ffi::PySlice_New(s_ptr, e_ptr, st_ptr) };
        if slice_ptr.is_null() {
            Err(RuntimeError::from_py_err(self.py, PyErr::fetch(self.py)))
        } else {
            Ok(unsafe { Bound::from_owned_ptr(self.py, slice_ptr) })
        }
    }

    /// Evaluates Python slice `obj[start:stop:step]`.
    pub fn slice(
        self,
        obj: &Bound<'py, PyAny>,
        start: Option<Bound<'py, PyAny>>,
        stop: Option<Bound<'py, PyAny>>,
        step: Option<Bound<'py, PyAny>>,
    ) -> SpyResult<Bound<'py, PyAny>> {
        let slice_obj = self.make_slice(start, stop, step)?;
        obj.get_item(slice_obj)
            .map_err(|err| RuntimeError::from_py_err(self.py, err))
    }

    /// Invokes a zero-argument Python method `obj.name()`.
    #[inline]
    pub fn call_method0(
        self,
        obj: &Bound<'py, PyAny>,
        name: &str,
    ) -> SpyResult<Bound<'py, PyAny>> {
        obj.call_method0(name)
            .map_err(|err| RuntimeError::from_py_err(self.py, err))
    }

    /// Invokes a Python method `obj.name(*pos, **kwargs)` with heterogeneous args and kwargs.
    #[inline]
    pub fn call_method(
        self,
        obj: &Bound<'py, PyAny>,
        name: &str,
        pos: &[Bound<'py, PyAny>],
        kwargs: &[(&str, Bound<'py, PyAny>)],
    ) -> SpyResult<Bound<'py, PyAny>> {
        let res = if kwargs.is_empty() {
            match pos {
                [] => obj.call_method0(name),
                [a] => obj.call_method1(name, (a,)),
                _ => {
                    let args = PyTuple::new(self.py, pos)
                        .map_err(|err| RuntimeError::from_py_err(self.py, err))?;
                    obj.call_method1(name, args)
                }
            }
        } else {
            let args = PyTuple::new(self.py, pos)
                .map_err(|err| RuntimeError::from_py_err(self.py, err))?;
            let kw = PyDict::new(self.py);
            for (k, v) in kwargs {
                kw.set_item(*k, v)
                    .map_err(|err| RuntimeError::from_py_err(self.py, err))?;
            }
            obj.call_method(name, args, Some(&kw))
        };
        res.map_err(|err| RuntimeError::from_py_err(self.py, err))
    }

    /// Invokes a zero-argument Python callable `obj()`.
    #[inline]
    pub fn call0(self, obj: &Bound<'py, PyAny>) -> SpyResult<Bound<'py, PyAny>> {
        obj.call0()
            .map_err(|err| RuntimeError::from_py_err(self.py, err))
    }

    /// Invokes a Python callable `obj(*pos, **kwargs)` with heterogeneous args and kwargs.
    #[inline]
    pub fn call(
        self,
        obj: &Bound<'py, PyAny>,
        pos: &[Bound<'py, PyAny>],
        kwargs: &[(&str, Bound<'py, PyAny>)],
    ) -> SpyResult<Bound<'py, PyAny>> {
        let res = if kwargs.is_empty() {
            match pos {
                [] => obj.call0(),
                [a] => obj.call1((a,)),
                _ => {
                    let args = PyTuple::new(self.py, pos)
                        .map_err(|err| RuntimeError::from_py_err(self.py, err))?;
                    obj.call1(args)
                }
            }
        } else {
            let args = PyTuple::new(self.py, pos)
                .map_err(|err| RuntimeError::from_py_err(self.py, err))?;
            let kw = PyDict::new(self.py);
            for (k, v) in kwargs {
                kw.set_item(*k, v)
                    .map_err(|err| RuntimeError::from_py_err(self.py, err))?;
            }
            obj.call(args, Some(&kw))
        };
        res.map_err(|err| RuntimeError::from_py_err(self.py, err))
    }

    /// Reads attribute `obj.name` using a lock-free interned [`CachedPyStr`] and consumes `obj`
    /// so dead SSA temporaries are freed immediately.
    #[inline]
    pub fn getattr_cached(
        self,
        obj: Bound<'py, PyAny>,
        cache: &CachedPyStr,
        name: &str,
    ) -> SpyResult<Bound<'py, PyAny>> {
        let py_name = cache.get(self.py, name);
        // SAFETY: GIL is held; `obj` and `py_name` are valid `PyObject` pointers.
        let res = unsafe { ffi::PyObject_GetAttr(obj.as_ptr(), py_name.as_ptr()) };
        drop(obj);
        if res.is_null() {
            Err(RuntimeError::from_py_err(self.py, PyErr::fetch(self.py)))
        } else {
            Ok(unsafe { Bound::from_owned_ptr(self.py, res) })
        }
    }

    /// Reads attribute `module.name` via an inline [`CachedPyAttr`] slot (single atomic load
    /// after first access).
    #[inline]
    pub fn mod_attr_cached(
        self,
        cache: &CachedPyAttr,
        module: &LazyPyModule,
        name: &str,
    ) -> SpyResult<Bound<'py, PyAny>> {
        Ok(cache.get(self.py, module, name)?.clone())
    }

    /// Consumes `obj` and returns `obj[key]`, immediately freeing dead SSA temporaries.
    #[inline]
    pub fn get_item_owned(
        self,
        obj: Bound<'py, PyAny>,
        key: Bound<'py, PyAny>,
    ) -> SpyResult<Bound<'py, PyAny>> {
        let res = obj
            .get_item(key)
            .map_err(|err| RuntimeError::from_py_err(self.py, err));
        drop(obj);
        res
    }

    /// Consumes `obj` and evaluates `obj[start:stop:step]`.
    #[inline]
    pub fn slice_owned(
        self,
        obj: Bound<'py, PyAny>,
        start: Option<Bound<'py, PyAny>>,
        stop: Option<Bound<'py, PyAny>>,
        step: Option<Bound<'py, PyAny>>,
    ) -> SpyResult<Bound<'py, PyAny>> {
        let slice_obj = self.make_slice(start, stop, step)?;
        let res = obj
            .get_item(slice_obj)
            .map_err(|err| RuntimeError::from_py_err(self.py, err));
        drop(obj);
        res
    }

    /// Calls a cached static module callable `module.name(*pos, **kw)` via PEP 590 vectorcall
    /// (zero `getattr`, zero `PyTuple` allocation, zero `PyDict` allocation).
    #[inline]
    pub fn call_mod_cached(
        self,
        cache: &CachedPyAttr,
        module: &LazyPyModule,
        name: &str,
        args: &[Bound<'py, PyAny>],
        nargs: usize,
        kwnames: Option<(&CachedPyKwnames, &[&str])>,
    ) -> SpyResult<Bound<'py, PyAny>> {
        let func = cache.get(self.py, module, name)?;
        let kw_ptr = match kwnames {
            Some((kc, names)) => kc.get(self.py, names).as_ptr(),
            None => ptr::null_mut(),
        };
        vectorcall_callable(self.py, func.as_ptr(), args, nargs, kw_ptr)
    }

    /// Calls `obj.name(*pos, **kw)` via PEP 590 `PyObject_VectorcallMethod` using an interned
    /// method name and optional cached `kwnames`, consuming `obj` immediately after the call.
    #[inline]
    pub fn call_method_cached(
        self,
        obj: Bound<'py, PyAny>,
        name_cache: &CachedPyStr,
        name: &str,
        args: &[Bound<'py, PyAny>],
        nargs: usize,
        kwnames: Option<(&CachedPyKwnames, &[&str])>,
    ) -> SpyResult<Bound<'py, PyAny>> {
        let py_name = name_cache.get(self.py, name);
        let kw_ptr = match kwnames {
            Some((kc, names)) => kc.get(self.py, names).as_ptr(),
            None => ptr::null_mut(),
        };
        let res = vectorcall_method(self.py, py_name.as_ptr(), obj.as_ptr(), args, nargs, kw_ptr);
        drop(obj);
        res
    }

    /// Calls `obj(*pos, **kw)` via PEP 590 `PyObject_Vectorcall`, consuming `obj` immediately.
    #[inline]
    pub fn call_vec_owned(
        self,
        obj: Bound<'py, PyAny>,
        args: &[Bound<'py, PyAny>],
        nargs: usize,
        kwnames: Option<(&CachedPyKwnames, &[&str])>,
    ) -> SpyResult<Bound<'py, PyAny>> {
        let kw_ptr = match kwnames {
            Some((kc, names)) => kc.get(self.py, names).as_ptr(),
            None => ptr::null_mut(),
        };
        let res = vectorcall_callable(self.py, obj.as_ptr(), args, nargs, kw_ptr);
        drop(obj);
        res
    }

    /// Evaluates Python unary negation (`-obj`) via direct C-API `PyNumber_Negative`.
    #[inline]
    pub fn unary_neg(self, obj: &Bound<'py, PyAny>) -> SpyResult<Bound<'py, PyAny>> {
        // SAFETY: GIL is held; `obj` is a valid `PyObject`.
        let res = unsafe { ffi::PyNumber_Negative(obj.as_ptr()) };
        if res.is_null() {
            Err(RuntimeError::from_py_err(self.py, PyErr::fetch(self.py)))
        } else {
            Ok(unsafe { Bound::from_owned_ptr(self.py, res) })
        }
    }

    /// Consuming version of [`Self::unary_neg`] for immediate SSA temporary release.
    #[inline]
    pub fn unary_neg_owned(self, obj: Bound<'py, PyAny>) -> SpyResult<Bound<'py, PyAny>> {
        let res = self.unary_neg(&obj);
        drop(obj);
        res
    }

    /// Evaluates Python logical negation (`not obj`).
    #[inline]
    pub fn unary_not(self, obj: &Bound<'py, PyAny>) -> SpyResult<Bound<'py, PyAny>> {
        let truthy = obj
            .is_truthy()
            .map_err(|err| RuntimeError::from_py_err(self.py, err))?;
        self.val(&!truthy)
    }

    /// Consuming version of [`Self::unary_not`].
    #[inline]
    pub fn unary_not_owned(self, obj: Bound<'py, PyAny>) -> SpyResult<Bound<'py, PyAny>> {
        let res = self.unary_not(&obj);
        drop(obj);
        res
    }

    /// Evaluates Python bitwise / boolean-mask inversion (`~obj`) via direct `PyNumber_Invert`.
    #[inline]
    pub fn unary_invert(self, obj: &Bound<'py, PyAny>) -> SpyResult<Bound<'py, PyAny>> {
        // SAFETY: GIL is held; `obj` is a valid `PyObject`.
        let res = unsafe { ffi::PyNumber_Invert(obj.as_ptr()) };
        if res.is_null() {
            Err(RuntimeError::from_py_err(self.py, PyErr::fetch(self.py)))
        } else {
            Ok(unsafe { Bound::from_owned_ptr(self.py, res) })
        }
    }

    /// Consuming version of [`Self::unary_invert`] for immediate SSA temporary release.
    #[inline]
    pub fn unary_invert_owned(self, obj: Bound<'py, PyAny>) -> SpyResult<Bound<'py, PyAny>> {
        let res = self.unary_invert(&obj);
        drop(obj);
        res
    }

    /// Direct enum-dispatched, consuming binary operator releasing `lhs` and `rhs` immediately
    /// after execution so large intermediate NumPy/Pandas/Polars arrays are freed right away.
    #[inline]
    pub fn binop_op(
        self,
        lhs: Bound<'py, PyAny>,
        op: SpyBinOp,
        rhs: Bound<'py, PyAny>,
    ) -> SpyResult<Bound<'py, PyAny>> {
        let l = lhs.as_ptr();
        let r = rhs.as_ptr();
        // SAFETY: GIL is held; `l` and `r` remain valid until `drop(lhs); drop(rhs);` below.
        let res = unsafe {
            match op {
                SpyBinOp::Add => ffi::PyNumber_Add(l, r),
                SpyBinOp::Sub => ffi::PyNumber_Subtract(l, r),
                SpyBinOp::Mul => ffi::PyNumber_Multiply(l, r),
                SpyBinOp::Div => ffi::PyNumber_TrueDivide(l, r),
                SpyBinOp::Rem => ffi::PyNumber_Remainder(l, r),
                SpyBinOp::BitAnd => ffi::PyNumber_And(l, r),
                SpyBinOp::BitOr => ffi::PyNumber_Or(l, r),
                SpyBinOp::BitXor => ffi::PyNumber_Xor(l, r),
                SpyBinOp::Eq => ffi::PyObject_RichCompare(l, r, ffi::Py_EQ),
                SpyBinOp::Ne => ffi::PyObject_RichCompare(l, r, ffi::Py_NE),
                SpyBinOp::Lt => ffi::PyObject_RichCompare(l, r, ffi::Py_LT),
                SpyBinOp::Le => ffi::PyObject_RichCompare(l, r, ffi::Py_LE),
                SpyBinOp::Gt => ffi::PyObject_RichCompare(l, r, ffi::Py_GT),
                SpyBinOp::Ge => ffi::PyObject_RichCompare(l, r, ffi::Py_GE),
            }
        };
        drop(lhs);
        drop(rhs);
        if res.is_null() {
            Err(RuntimeError::from_py_err(self.py, PyErr::fetch(self.py)))
        } else {
            Ok(unsafe { Bound::from_owned_ptr(self.py, res) })
        }
    }

    /// Evaluates a Python binary operator (`+`, `-`, `*`, `/`, `%`, `&`, `|`, `^`, `==`, `!=`,
    /// `<`, `<=`, `>`, `>=`), using rich comparisons so Pandas Series and NumPy array boolean
    /// masks return live mask objects rather than raising ambiguous-truth-value errors.
    #[inline]
    pub fn binop(
        self,
        lhs: &Bound<'py, PyAny>,
        op: &str,
        rhs: &Bound<'py, PyAny>,
    ) -> SpyResult<Bound<'py, PyAny>> {
        let res = match op {
            "+" => lhs.add(rhs),
            "-" => lhs.sub(rhs),
            "*" => lhs.mul(rhs),
            "/" => lhs.div(rhs),
            "%" => lhs.rem(rhs),
            "&" => lhs.bitand(rhs),
            "|" => lhs.bitor(rhs),
            "^" => lhs.bitxor(rhs),
            "==" => lhs.rich_compare(rhs, CompareOp::Eq),
            "!=" => lhs.rich_compare(rhs, CompareOp::Ne),
            "<" => lhs.rich_compare(rhs, CompareOp::Lt),
            "<=" => lhs.rich_compare(rhs, CompareOp::Le),
            ">" => lhs.rich_compare(rhs, CompareOp::Gt),
            ">=" => lhs.rich_compare(rhs, CompareOp::Ge),
            other => Err(pyo3::exceptions::PyValueError::new_err(format!(
                "unsupported Python binary operator `{other}`"
            ))),
        };
        res.map_err(|err| RuntimeError::from_py_err(self.py, err))
    }

    /// Fast bulk extraction into `Vec<T>` via PEP 3118 `PyBuffer<T>` `memcpy` for NumPy arrays,
    /// `memoryview`, `array.array`, and Pandas/Polars Series, falling back to generic extraction.
    #[inline]
    pub fn extract_vec<T>(self, obj: Bound<'py, PyAny>) -> SpyResult<Vec<T>>
    where
        T: Element + Copy + Default + for<'a> FromPyObjectOwned<'a>,
    {
        if let Some(v) = try_extract_vec_buffer::<T>(&obj) {
            return Ok(v);
        }
        extract_bound_with_context(&obj)
    }

    /// Wraps a GIL-bound Python object into an owned [`SpyObject`].
    #[inline]
    pub fn wrap(self, obj: Bound<'py, PyAny>) -> SpyObject {
        SpyObject::from_py_any(obj.unbind())
    }

    /// Extracts a GIL-bound Python object directly into a native Rust type `R`
    /// with structured Python-vs-Rust type diagnostics on conversion failure.
    #[inline]
    pub fn extract<R>(self, obj: Bound<'py, PyAny>) -> SpyResult<R>
    where
        R: for<'a> FromPyObjectOwned<'a>,
    {
        extract_bound_with_context(&obj)
    }
}

fn extract_bound_with_context<'py, R>(obj: &Bound<'py, PyAny>) -> SpyResult<R>
where
    R: for<'a> FromPyObjectOwned<'a>,
{
    match obj.extract::<R>() {
        Ok(val) => Ok(val),
        Err(first_err) => {
            // Generic duck-typing fallback for NumPy / Pandas / PyTorch scalars (`.item()`)
            // and arrays / Series / Index (`.tolist()`) without hardcoding library wrappers.
            if obj.hasattr("item").unwrap_or(false)
                && let Ok(scalar) = obj.call_method0("item")
                && let Ok(val) = scalar.extract::<R>()
            {
                return Ok(val);
            }
            if obj.hasattr("tolist").unwrap_or(false)
                && let Ok(list_obj) = obj.call_method0("tolist")
                && let Ok(val) = list_obj.extract::<R>()
            {
                return Ok(val);
            }

            let actual_python_type = obj
                .get_type()
                .name()
                .map(|n| n.to_string())
                .unwrap_or_else(|_| "<unknown>".to_owned());
            let py_err: PyErr = first_err.into();
            let detail = py_err
                .value(obj.py())
                .str()
                .map(|s| s.to_string())
                .unwrap_or_else(|_| py_err.to_string());
            Err(RuntimeError::ConversionError {
                expected_rust_type: std::any::type_name::<R>().to_owned(),
                actual_python_type,
                detail,
            })
        }
    }
}

/// Binary byte buffer bridging Rust `Vec<u8>`/`&[u8]` directly to/from Python `bytes`/`bytearray`
/// without per-byte integer boxing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SpyBytes(pub Vec<u8>);

impl SpyBytes {
    /// Creates a new `SpyBytes` buffer from an owned `Vec<u8>`.
    #[inline]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Consumes this wrapper and returns the inner `Vec<u8>`.
    #[inline]
    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }

    /// Borrows the underlying byte slice.
    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

impl Deref for SpyBytes {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<[u8]> for SpyBytes {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl From<Vec<u8>> for SpyBytes {
    #[inline]
    fn from(v: Vec<u8>) -> Self {
        Self(v)
    }
}

impl From<&[u8]> for SpyBytes {
    #[inline]
    fn from(slice: &[u8]) -> Self {
        Self(slice.to_vec())
    }
}

impl From<SpyBytes> for Vec<u8> {
    #[inline]
    fn from(b: SpyBytes) -> Self {
        b.0
    }
}

impl SpyToPy for SpyBytes {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        Ok(PyBytes::new(py, &self.0).into_any())
    }
}

impl<'py> IntoPyObject<'py> for SpyBytes {
    type Target = PyBytes;
    type Output = Bound<'py, PyBytes>;
    type Error = Infallible;

    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {
        Ok(PyBytes::new(py, &self.0))
    }
}

impl<'py> IntoPyObject<'py> for &SpyBytes {
    type Target = PyBytes;
    type Output = Bound<'py, PyBytes>;
    type Error = Infallible;

    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {
        Ok(PyBytes::new(py, &self.0))
    }
}

impl<'a, 'py> FromPyObject<'a, 'py> for SpyBytes {
    type Error = PyErr;

    fn extract(obj: Borrowed<'a, 'py, PyAny>) -> Result<Self, Self::Error> {
        let bytes: Vec<u8> = obj.extract()?;
        Ok(Self(bytes))
    }
}

/// Extracts a named field from either a Python mapping (`obj[field]`) or a Python object
/// attribute (`obj.field`) for [`impl_spy_record!`] struct conversions.
pub fn extract_record_field<'py, T>(obj: &Bound<'py, PyAny>, field: &str) -> PyResult<T>
where
    T: for<'a> FromPyObjectOwned<'a>,
{
    let raw = if let Ok(dict) = obj.cast::<PyDict>() {
        dict.get_item(field)?.ok_or_else(|| {
            pyo3::exceptions::PyKeyError::new_err(format!("missing required field `{field}`"))
        })?
    } else if let Ok(item) = obj.get_item(field) {
        item
    } else {
        obj.getattr(field)?
    };
    raw.extract::<T>().map_err(|err| {
        let actual = raw
            .get_type()
            .name()
            .map(|n| n.to_string())
            .unwrap_or_else(|_| "<unknown>".to_owned());
        let py_err: PyErr = err.into();
        let detail = py_err
            .value(raw.py())
            .str()
            .map(|s| s.to_string())
            .unwrap_or_else(|_| py_err.to_string());
        pyo3::exceptions::PyTypeError::new_err(format!(
            "field `{field}`: cannot convert Python `{actual}` into Rust `{}` ({detail})",
            std::any::type_name::<T>()
        ))
    })
}

/// Borrow-safe Rust/SPY -> Python conversion trait used by Phase 5 generated code.
///
/// Converting by shared reference (`&self`) ensures Rust variables and `SpyObject` bindings
/// can be passed into Python expressions multiple times without being moved.
pub trait SpyToPy {
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>>;
}

impl<T: SpyToPy + ?Sized> SpyToPy for &T {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        (**self).to_spy_py(py)
    }
}

impl<T: SpyToPy + ?Sized> SpyToPy for &mut T {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        (**self).to_spy_py(py)
    }
}

impl<T: SpyToPy + ?Sized> SpyToPy for Box<T> {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        (**self).to_spy_py(py)
    }
}

impl<T: SpyToPy + ?Sized> SpyToPy for Rc<T> {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        (**self).to_spy_py(py)
    }
}

impl<T: SpyToPy + ?Sized> SpyToPy for Arc<T> {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        (**self).to_spy_py(py)
    }
}

impl SpyToPy for str {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        pyo3::IntoPyObjectExt::into_bound_py_any(self, py)
            .map_err(|err| RuntimeError::from_py_err(py, err))
    }
}

impl SpyToPy for String {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        self.as_str().to_spy_py(py)
    }
}

impl SpyToPy for Cow<'_, str> {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        self.as_ref().to_spy_py(py)
    }
}

impl SpyToPy for () {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        Ok(py.None().into_bound(py))
    }
}

macro_rules! impl_spy_to_py_copy {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl SpyToPy for $ty {
                #[inline]
                fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
                    pyo3::IntoPyObjectExt::into_bound_py_any(*self, py)
                        .map_err(|err| RuntimeError::from_py_err(py, err))
                }
            }
        )+
    };
}

impl_spy_to_py_copy!(
    bool, char, i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize, f32, f64
);

impl<T: SpyToPy> SpyToPy for Option<T> {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        match self {
            Some(v) => v.to_spy_py(py),
            None => Ok(py.None().into_bound(py)),
        }
    }
}

impl<T: SpyToPy> SpyToPy for [T] {
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        // Single-allocation pre-sized `PyList_New` + `PyList_SET_ITEM` (steals ownership, zero resize).
        // SAFETY: GIL is held; on error all previously set slots are cleaned up by `Py_DECREF`.
        unsafe {
            let list_ptr = ffi::PyList_New(self.len() as ffi::Py_ssize_t);
            if list_ptr.is_null() {
                return Err(RuntimeError::from_py_err(py, PyErr::fetch(py)));
            }
            for (idx, item) in self.iter().enumerate() {
                match item.to_spy_py(py) {
                    Ok(py_item) => {
                        ffi::PyList_SET_ITEM(list_ptr, idx as ffi::Py_ssize_t, py_item.into_ptr());
                    }
                    Err(err) => {
                        ffi::Py_DECREF(list_ptr);
                        return Err(err);
                    }
                }
            }
            Ok(Bound::from_owned_ptr(py, list_ptr))
        }
    }
}

impl<T: SpyToPy, const N: usize> SpyToPy for [T; N] {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        self.as_slice().to_spy_py(py)
    }
}

impl<T: SpyToPy> SpyToPy for Vec<T> {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        self.as_slice().to_spy_py(py)
    }
}

impl<K: SpyToPy, V: SpyToPy, S: BuildHasher> SpyToPy for HashMap<K, V, S> {
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        let dict = PyDict::new(py);
        for (k, v) in self {
            let py_k = k.to_spy_py(py)?;
            let py_v = v.to_spy_py(py)?;
            dict.set_item(py_k, py_v)
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
        }
        Ok(dict.into_any())
    }
}

impl<K: SpyToPy, V: SpyToPy> SpyToPy for BTreeMap<K, V> {
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        let dict = PyDict::new(py);
        for (k, v) in self {
            let py_k = k.to_spy_py(py)?;
            let py_v = v.to_spy_py(py)?;
            dict.set_item(py_k, py_v)
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
        }
        Ok(dict.into_any())
    }
}

impl<T: SpyToPy, S: BuildHasher> SpyToPy for HashSet<T, S> {
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        let set = PySet::empty(py).map_err(|err| RuntimeError::from_py_err(py, err))?;
        for item in self {
            let py_item = item.to_spy_py(py)?;
            set.add(py_item)
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
        }
        Ok(set.into_any())
    }
}

impl<T: SpyToPy> SpyToPy for BTreeSet<T> {
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        let set = PySet::empty(py).map_err(|err| RuntimeError::from_py_err(py, err))?;
        for item in self {
            let py_item = item.to_spy_py(py)?;
            set.add(py_item)
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
        }
        Ok(set.into_any())
    }
}

macro_rules! impl_spy_to_py_tuple {
    ($(($($idx:tt : $T:ident),+)),+ $(,)?) => {
        $(
            impl<$($T: SpyToPy),+> SpyToPy for ($($T,)+) {
                fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
                    let items = [$(self.$idx.to_spy_py(py)?),+];
                    let tuple = PyTuple::new(py, items)
                        .map_err(|err| RuntimeError::from_py_err(py, err))?;
                    Ok(tuple.into_any())
                }
            }
        )+
    };
}

impl_spy_to_py_tuple!(
    (0: A),
    (0: A, 1: B),
    (0: A, 1: B, 2: C),
    (0: A, 1: B, 2: C, 3: D),
    (0: A, 1: B, 2: C, 3: D, 4: E),
    (0: A, 1: B, 2: C, 3: D, 4: E, 5: F),
);

impl SpyToPy for SpyObject {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        Ok(self.inner.bind(py).clone())
    }
}

impl SpyToPy for SpyCallable {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        Ok(self.inner.bind(py).clone())
    }
}

impl SpyToPy for SpyModule {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        Ok(self.inner.bind(py).clone().into_any())
    }
}

impl SpyToPy for LazyPyModule {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        Ok(self.bind(py)?.clone().into_any())
    }
}

/// Unwraps a [`SpyResult`] produced by Phase 5 lowered Python syntax, printing a
/// source-located runtime diagnostic and exiting cleanly on failure.
#[inline]
pub fn unwrap_or_exit<T>(res: SpyResult<T>, location: &str, snippet: &str) -> T {
    match res {
        Ok(val) => val,
        Err(err) => {
            eprintln!("spy runtime error at {location} (`{snippet}`):\n  {err}");
            std::process::exit(1);
        }
    }
}

/// A single navigation hop inside [`SpyObject::navigate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpyPathStep<'a> {
    /// Attribute lookup (`obj.name`).
    Attr(&'a str),
    /// String key lookup (`obj["key"]`).
    Key(&'a str),
    /// Integer index lookup (`obj[idx]`).
    Index(isize),
}

impl<'a> From<&'a str> for SpyPathStep<'a> {
    fn from(key: &'a str) -> Self {
        Self::Key(key)
    }
}

impl From<isize> for SpyPathStep<'_> {
    fn from(index: isize) -> Self {
        Self::Index(index)
    }
}

impl From<usize> for SpyPathStep<'_> {
    fn from(index: usize) -> Self {
        Self::Index(isize::try_from(index).unwrap_or(isize::MAX))
    }
}

/// Pre-bound callable Python function or method avoiding repeated attribute lookups.
pub struct SpyCallable {
    inner: Py<PyAny>,
}

impl SpyCallable {
    /// Wraps an unbound callable `Py<PyAny>`.
    #[inline]
    pub fn from_py_any(inner: Py<PyAny>) -> Self {
        Self { inner }
    }

    /// Returns a reference to the underlying `Py<PyAny>`.
    #[inline]
    pub fn as_py(&self) -> &Py<PyAny> {
        &self.inner
    }

    /// Converts this callable into a generic [`SpyObject`].
    pub fn as_object(&self) -> SpyObject {
        SpyRuntime::with_gil(|py| SpyObject::from_py_any(self.inner.clone_ref(py)))
    }

    /// Calls this bound callable with positional arguments and extracts `R`.
    #[inline]
    pub fn call<A, R>(&self, args: A) -> SpyResult<R>
    where
        A: for<'py> PyCallArgs<'py>,
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            self.inner
                .bind(py)
                .call1(args)?
                .extract::<R>()
                .map_err(|e| -> PyErr { e.into() })
        })
    }

    /// Calls this bound callable with zero arguments and extracts `R`.
    #[inline]
    pub fn call0<R>(&self) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            self.inner
                .bind(py)
                .call0()?
                .extract::<R>()
                .map_err(|e| -> PyErr { e.into() })
        })
    }

    /// Calls this bound callable with positional arguments and returns a [`SpyObject`].
    #[inline]
    pub fn call_obj<A>(&self, args: A) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            let res = self.inner.bind(py).call1(args)?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }

    /// Calls this bound callable with positional and keyword arguments, returning a [`SpyObject`].
    pub fn call_kw<A, V>(&self, args: A, kwargs: &[(&str, V)]) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
        V: Clone + for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            let dict = PyDict::new(py);
            for (k, v) in kwargs {
                dict.set_item(*k, v.clone())?;
            }
            let res = call_with_optional_kwargs(self.inner.bind(py), args, &dict)?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }
}

impl Clone for SpyCallable {
    fn clone(&self) -> Self {
        SpyRuntime::with_gil(|py| Self {
            inner: self.inner.clone_ref(py),
        })
    }
}

impl fmt::Debug for SpyCallable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SpyCallable({:?})", self.as_object())
    }
}

impl<'py> IntoPyObject<'py> for SpyCallable {
    type Target = PyAny;
    type Output = Bound<'py, PyAny>;
    type Error = Infallible;

    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {
        Ok(self.inner.into_bound(py))
    }
}

impl<'a, 'py> IntoPyObject<'py> for &'a SpyCallable {
    type Target = PyAny;
    type Output = Borrowed<'a, 'py, PyAny>;
    type Error = Infallible;

    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {
        Ok(self.inner.bind_borrowed(py))
    }
}

/// Owned handle to a Python object that can be safely stored and passed across Rust/Python boundaries.
pub struct SpyObject {
    inner: Py<PyAny>,
}

impl SpyObject {
    /// Wraps an unbound `Py<PyAny>`.
    #[inline]
    pub fn from_py_any(inner: Py<PyAny>) -> Self {
        Self { inner }
    }

    /// Returns Python `None` wrapped as a [`SpyObject`].
    pub fn none() -> Self {
        SpyRuntime::with_gil(|py| Self { inner: py.None() })
    }

    /// Creates a new empty Python `dict`.
    pub fn new_dict() -> Self {
        SpyRuntime::with_gil(|py| Self {
            inner: PyDict::new(py).into_any().unbind(),
        })
    }

    /// Creates a new empty Python `list`.
    pub fn new_list() -> Self {
        SpyRuntime::with_gil(|py| Self {
            inner: PyList::empty(py).into_any().unbind(),
        })
    }

    /// Converts a Rust value into a `SpyObject`.
    pub fn from_rust<T>(value: T) -> SpyResult<Self>
    where
        T: for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            let bound = value.into_pyobject(py).map_err(Into::into)?;
            Ok(Self {
                inner: bound.into_any().unbind(),
            })
        })
    }

    /// Creates a Python `bytes` object directly from a Rust byte slice.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        SpyRuntime::with_gil(|py| Self {
            inner: PyBytes::new(py, bytes).into_any().unbind(),
        })
    }

    /// Builds a Python `dict` from an iterator of `(key, value)` pairs.
    pub fn dict_from<K, V, I>(entries: I) -> SpyResult<Self>
    where
        I: IntoIterator<Item = (K, V)>,
        K: for<'py> IntoPyObject<'py>,
        V: for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            let dict = PyDict::new(py);
            for (k, v) in entries {
                dict.set_item(k, v)?;
            }
            Ok(Self {
                inner: dict.into_any().unbind(),
            })
        })
    }

    /// Builds a Python `list` from an iterator of Rust items.
    pub fn list_from<T, I>(items: I) -> SpyResult<Self>
    where
        I: IntoIterator<Item = T>,
        T: for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            let list = PyList::empty(py);
            for item in items {
                list.append(item)?;
            }
            Ok(Self {
                inner: list.into_any().unbind(),
            })
        })
    }

    /// Returns a reference to the underlying `Py<PyAny>`.
    #[inline]
    pub fn as_py(&self) -> &Py<PyAny> {
        &self.inner
    }

    /// Converts this `SpyObject` into a reusable [`SpyCallable`].
    pub fn into_callable(self) -> SpyCallable {
        SpyCallable { inner: self.inner }
    }

    /// Extracts this Python object into a Rust value with structured type diagnostics.
    #[inline]
    pub fn extract<R>(&self) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::with_gil(|py| extract_bound_with_context(self.inner.bind(py)))
    }

    /// Returns `true` if the underlying Python object is `None`.
    pub fn is_none(&self) -> bool {
        SpyRuntime::with_gil(|py| self.inner.is_none(py))
    }

    /// Evaluates Python truthiness (`bool(self)`).
    pub fn is_truthy(&self) -> SpyResult<bool> {
        SpyRuntime::try_with_gil(|py| self.inner.bind(py).is_truthy())
    }

    /// Convenience conversion to `bool`.
    pub fn as_bool(&self) -> SpyResult<bool> {
        self.extract()
    }

    /// Convenience conversion to `i32`.
    pub fn as_i32(&self) -> SpyResult<i32> {
        self.extract()
    }

    /// Convenience conversion to `i64`.
    pub fn as_i64(&self) -> SpyResult<i64> {
        self.extract()
    }

    /// Convenience conversion to `u64`.
    pub fn as_u64(&self) -> SpyResult<u64> {
        self.extract()
    }

    /// Convenience conversion to `usize`.
    pub fn as_usize(&self) -> SpyResult<usize> {
        self.extract()
    }

    /// Convenience conversion to `f32`.
    pub fn as_f32(&self) -> SpyResult<f32> {
        self.extract()
    }

    /// Convenience conversion to `f64`.
    pub fn as_f64(&self) -> SpyResult<f64> {
        self.extract()
    }

    /// Convenience conversion to `String`.
    pub fn as_string(&self) -> SpyResult<String> {
        self.extract()
    }

    /// Convenience conversion to `Option<T>` (`None` -> `Ok(None)`, otherwise extracts `T`).
    pub fn as_option<T>(&self) -> SpyResult<Option<T>>
    where
        T: for<'py> FromPyObjectOwned<'py>,
    {
        self.extract()
    }

    /// Extracts any Python iterable (list, tuple, set, range, dict view, generator) into `Vec<T>`.
    pub fn to_vec<T>(&self) -> SpyResult<Vec<T>>
    where
        T: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::with_gil(|py| {
            let bound = self.inner.bind(py);
            let iter = bound
                .try_iter()
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
            let mut out = Vec::new();
            for item in iter {
                let elem = item.map_err(|err| RuntimeError::from_py_err(py, err))?;
                out.push(extract_bound_with_context::<T>(&elem)?);
            }
            Ok(out)
        })
    }

    /// Extracts Python `bytes`, `bytearray`, or a byte sequence into `Vec<u8>`.
    pub fn to_bytes(&self) -> SpyResult<Vec<u8>> {
        self.extract()
    }

    /// Extracts a Python mapping into a `HashMap<K, V>`.
    pub fn to_hashmap<K, V>(&self) -> SpyResult<HashMap<K, V>>
    where
        K: Eq + Hash + for<'py> FromPyObjectOwned<'py>,
        V: for<'py> FromPyObjectOwned<'py>,
    {
        self.extract()
    }

    /// Extracts a Python mapping into a `BTreeMap<K, V>`.
    pub fn to_btreemap<K, V>(&self) -> SpyResult<BTreeMap<K, V>>
    where
        K: Ord + for<'py> FromPyObjectOwned<'py>,
        V: for<'py> FromPyObjectOwned<'py>,
    {
        self.extract()
    }

    /// Extracts a Python `set`, `frozenset`, or any iterable into a `HashSet<T>`.
    pub fn to_hashset<T>(&self) -> SpyResult<HashSet<T>>
    where
        T: Eq + Hash + for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::with_gil(|py| {
            let bound = self.inner.bind(py);
            let iter = bound
                .try_iter()
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
            let mut out = HashSet::new();
            for item in iter {
                let elem = item.map_err(|err| RuntimeError::from_py_err(py, err))?;
                out.insert(extract_bound_with_context::<T>(&elem)?);
            }
            Ok(out)
        })
    }

    /// Extracts a Python `set`, `frozenset`, or any iterable into a `BTreeSet<T>`.
    pub fn to_btreeset<T>(&self) -> SpyResult<BTreeSet<T>>
    where
        T: Ord + for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::with_gil(|py| {
            let bound = self.inner.bind(py);
            let iter = bound
                .try_iter()
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
            let mut out = BTreeSet::new();
            for item in iter {
                let elem = item.map_err(|err| RuntimeError::from_py_err(py, err))?;
                out.insert(extract_bound_with_context::<T>(&elem)?);
            }
            Ok(out)
        })
    }

    /// Extracts a 2-element Python tuple/sequence into `(A, B)`.
    pub fn to_tuple2<A, B>(&self) -> SpyResult<(A, B)>
    where
        A: for<'py> FromPyObjectOwned<'py>,
        B: for<'py> FromPyObjectOwned<'py>,
    {
        self.extract()
    }

    /// Extracts a 3-element Python tuple/sequence into `(A, B, C)`.
    pub fn to_tuple3<A, B, C>(&self) -> SpyResult<(A, B, C)>
    where
        A: for<'py> FromPyObjectOwned<'py>,
        B: for<'py> FromPyObjectOwned<'py>,
        C: for<'py> FromPyObjectOwned<'py>,
    {
        self.extract()
    }

    /// Returns the keys of a Python dict/mapping as a `Vec<SpyObject>`.
    pub fn keys(&self) -> SpyResult<Vec<SpyObject>> {
        self.method0("keys")?.iter_objects()
    }

    /// Returns the values of a Python dict/mapping as a `Vec<SpyObject>`.
    pub fn values(&self) -> SpyResult<Vec<SpyObject>> {
        self.method0("values")?.iter_objects()
    }

    /// Returns the `(key, value)` pairs of a Python dict/mapping as `Vec<(SpyObject, SpyObject)>`.
    pub fn items(&self) -> SpyResult<Vec<(SpyObject, SpyObject)>> {
        self.method0("items")?.to_vec()
    }

    /// Iterates over a Python iterable and collects each element as a [`SpyObject`].
    pub fn iter_objects(&self) -> SpyResult<Vec<SpyObject>> {
        SpyRuntime::try_with_gil(|py| {
            let iter = self.inner.bind(py).try_iter()?;
            let mut items = Vec::new();
            for elem in iter {
                items.push(SpyObject::from_py_any(elem?.unbind()));
            }
            Ok(items)
        })
    }

    /// Reads an attribute as another `SpyObject`.
    #[inline]
    pub fn attr(&self, name: &str) -> SpyResult<SpyObject> {
        SpyRuntime::try_with_gil(|py| {
            let val = self.inner.bind(py).getattr(name)?;
            Ok(SpyObject::from_py_any(val.unbind()))
        })
    }

    /// Reads and converts an attribute into a Rust type `R`.
    #[inline]
    pub fn get_attr<R>(&self, name: &str) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            self.inner
                .bind(py)
                .getattr(name)?
                .extract::<R>()
                .map_err(|e| -> PyErr { e.into() })
        })
    }

    /// Sets an attribute on this Python object.
    #[inline]
    pub fn set_attr<V>(&self, name: &str, value: V) -> SpyResult<()>
    where
        V: for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| self.inner.bind(py).setattr(name, value))
    }

    /// Returns `true` if the object exposes attribute `name` (`hasattr(self, name)`).
    pub fn has_attr(&self, name: &str) -> SpyResult<bool> {
        SpyRuntime::try_with_gil(|py| self.inner.bind(py).hasattr(name))
    }

    /// Calls a method on this object with positional arguments and converts the result to `R`.
    #[inline]
    pub fn call_method<A, R>(&self, name: &str, args: A) -> SpyResult<R>
    where
        A: for<'py> PyCallArgs<'py>,
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            self.inner
                .bind(py)
                .call_method1(name, args)?
                .extract::<R>()
                .map_err(|e| -> PyErr { e.into() })
        })
    }

    /// Calls a zero-argument method on this object and converts the result to `R`.
    #[inline]
    pub fn call_method0<R>(&self, name: &str) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            self.inner
                .bind(py)
                .call_method0(name)?
                .extract::<R>()
                .map_err(|e| -> PyErr { e.into() })
        })
    }

    /// Calls a method on this object and returns the raw `SpyObject` result.
    #[inline]
    pub fn method<A>(&self, name: &str, args: A) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            let res = self.inner.bind(py).call_method1(name, args)?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }

    /// Calls a zero-argument method on this object and returns the raw `SpyObject` result.
    #[inline]
    pub fn method0(&self, name: &str) -> SpyResult<SpyObject> {
        SpyRuntime::try_with_gil(|py| {
            let res = self.inner.bind(py).call_method0(name)?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }

    /// Calls a method with positional and keyword arguments, returning a [`SpyObject`].
    pub fn method_kw<A, V>(&self, name: &str, args: A, kwargs: &[(&str, V)]) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
        V: Clone + for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            let dict = PyDict::new(py);
            for (k, v) in kwargs {
                dict.set_item(*k, v.clone())?;
            }
            let bound = self.inner.bind(py);
            let res = if dict.is_empty() {
                bound.call_method1(name, args)?
            } else {
                bound.call_method(name, args, Some(&dict))?
            };
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }

    /// Calls this object directly (when callable) and extracts `R`.
    #[inline]
    pub fn call<A, R>(&self, args: A) -> SpyResult<R>
    where
        A: for<'py> PyCallArgs<'py>,
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            self.inner
                .bind(py)
                .call1(args)?
                .extract::<R>()
                .map_err(|e| -> PyErr { e.into() })
        })
    }

    /// Calls this object directly (when callable) and returns a `SpyObject`.
    #[inline]
    pub fn call_obj<A>(&self, args: A) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            let res = self.inner.bind(py).call1(args)?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }

    /// Calls this callable object with positional and keyword arguments, returning a `SpyObject`.
    pub fn call_kw<A, V>(&self, args: A, kwargs: &[(&str, V)]) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
        V: Clone + for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            let dict = PyDict::new(py);
            for (k, v) in kwargs {
                dict.set_item(*k, v.clone())?;
            }
            let res = call_with_optional_kwargs(self.inner.bind(py), args, &dict)?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }

    /// Indexes into this object (`self[key]`).
    #[inline]
    pub fn get_item<K>(&self, key: K) -> SpyResult<SpyObject>
    where
        K: for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            let res = self.inner.bind(py).get_item(key)?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }

    /// Fluent alias for [`SpyObject::get_item`] (`obj.at("col")`).
    #[inline]
    pub fn at<K>(&self, key: K) -> SpyResult<SpyObject>
    where
        K: for<'py> IntoPyObject<'py>,
    {
        self.get_item(key)
    }

    /// Indexes into this object and immediately extracts the element as `R`.
    #[inline]
    pub fn at_as<K, R>(&self, key: K) -> SpyResult<R>
    where
        K: for<'py> IntoPyObject<'py>,
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            self.inner
                .bind(py)
                .get_item(key)?
                .extract::<R>()
                .map_err(|e| -> PyErr { e.into() })
        })
    }

    /// Assigns an item on this object (`self[key] = value`).
    #[inline]
    pub fn set_item<K, V>(&self, key: K, value: V) -> SpyResult<()>
    where
        K: for<'py> IntoPyObject<'py>,
        V: for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| self.inner.bind(py).set_item(key, value))
    }

    /// Deletes an item from this object (`del self[key]`).
    #[inline]
    pub fn del_item<K>(&self, key: K) -> SpyResult<()>
    where
        K: for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| self.inner.bind(py).del_item(key))
    }

    /// Evaluates a Python slice (`self[start:stop:step]`).
    pub fn slice(
        &self,
        start: Option<isize>,
        stop: Option<isize>,
        step: Option<isize>,
    ) -> SpyResult<SpyObject> {
        SpyRuntime::try_with_gil(|py| {
            let slice_obj = PySlice::new_bound_indices(py, start, stop, step)?;
            let res = self.inner.bind(py).get_item(slice_obj)?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }

    /// Returns `len(self)`.
    pub fn len(&self) -> SpyResult<usize> {
        SpyRuntime::try_with_gil(|py| self.inner.bind(py).len())
    }

    /// Returns `len(self) == 0`.
    pub fn is_empty(&self) -> SpyResult<bool> {
        Ok(self.len()? == 0)
    }

    /// Evaluates membership (`item in self`).
    pub fn contains<T>(&self, item: T) -> SpyResult<bool>
    where
        T: for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| self.inner.bind(py).contains(item))
    }

    /// Traverses a multi-hop attribute / key / index path in a single GIL acquisition.
    pub fn navigate(&self, steps: &[SpyPathStep<'_>]) -> SpyResult<SpyObject> {
        SpyRuntime::try_with_gil(|py| {
            let mut cur = self.inner.bind(py).clone();
            for step in steps {
                cur = match step {
                    SpyPathStep::Attr(name) => cur.getattr(*name)?,
                    SpyPathStep::Key(key) => cur.get_item(*key)?,
                    SpyPathStep::Index(idx) => cur.get_item(*idx)?,
                };
            }
            Ok(SpyObject::from_py_any(cur.unbind()))
        })
    }

    /// Compares two Python values using Python equality (`self == other`).
    pub fn eq_py<T>(&self, other: T) -> SpyResult<bool>
    where
        T: for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| self.inner.bind(py).eq(other))
    }

    /// Returns the Python type name (`type(self).__name__`).
    pub fn type_name(&self) -> SpyResult<String> {
        SpyRuntime::try_with_gil(|py| {
            let name = self.inner.bind(py).get_type().name()?.to_string();
            Ok(name)
        })
    }

    /// Returns `repr(self)`.
    pub fn repr(&self) -> SpyResult<String> {
        SpyRuntime::try_with_gil(|py| {
            let repr = self.inner.bind(py).repr()?.to_string();
            Ok(repr)
        })
    }

    /// Returns `str(self)`.
    pub fn str_value(&self) -> SpyResult<String> {
        SpyRuntime::try_with_gil(|py| {
            let s = self.inner.bind(py).str()?.to_string();
            Ok(s)
        })
    }
}

trait PySliceExt<'py> {
    fn new_bound_indices(
        py: Python<'py>,
        start: Option<isize>,
        stop: Option<isize>,
        step: Option<isize>,
    ) -> PyResult<Bound<'py, PySlice>>;
}

impl<'py> PySliceExt<'py> for PySlice {
    fn new_bound_indices(
        py: Python<'py>,
        start: Option<isize>,
        stop: Option<isize>,
        step: Option<isize>,
    ) -> PyResult<Bound<'py, PySlice>> {
        let builtins = PyModule::import(py, "builtins")?;
        let slice_cls = builtins.getattr("slice")?;
        let raw = slice_cls.call1((start, stop, step))?;
        Ok(raw.cast_into::<PySlice>()?)
    }
}

/// Extension trait enabling fluent chaining on `SpyResult<SpyObject>` values.
#[allow(clippy::wrong_self_convention)]
pub trait SpyResultExt {
    fn attr(self, name: &str) -> SpyResult<SpyObject>;
    fn get_attr<R>(self, name: &str) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>;
    fn at<K>(self, key: K) -> SpyResult<SpyObject>
    where
        K: for<'py> IntoPyObject<'py>;
    fn at_as<K, R>(self, key: K) -> SpyResult<R>
    where
        K: for<'py> IntoPyObject<'py>,
        R: for<'py> FromPyObjectOwned<'py>;
    fn slice(self, start: Option<isize>, stop: Option<isize>, step: Option<isize>) -> SpyResult<SpyObject>;
    fn method<A>(self, name: &str, args: A) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>;
    fn method0(self, name: &str) -> SpyResult<SpyObject>;
    fn method_kw<A, V>(self, name: &str, args: A, kwargs: &[(&str, V)]) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
        V: Clone + for<'py> IntoPyObject<'py>;
    fn call_method<A, R>(self, name: &str, args: A) -> SpyResult<R>
    where
        A: for<'py> PyCallArgs<'py>,
        R: for<'py> FromPyObjectOwned<'py>;
    fn call_method0<R>(self, name: &str) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>;
    fn call<A, R>(self, args: A) -> SpyResult<R>
    where
        A: for<'py> PyCallArgs<'py>,
        R: for<'py> FromPyObjectOwned<'py>;
    fn call_obj<A>(self, args: A) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>;
    fn navigate(self, steps: &[SpyPathStep<'_>]) -> SpyResult<SpyObject>;
    fn extract<R>(self) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>;
    fn as_bool(self) -> SpyResult<bool>;
    fn as_i32(self) -> SpyResult<i32>;
    fn as_i64(self) -> SpyResult<i64>;
    fn as_u64(self) -> SpyResult<u64>;
    fn as_usize(self) -> SpyResult<usize>;
    fn as_f32(self) -> SpyResult<f32>;
    fn as_f64(self) -> SpyResult<f64>;
    fn as_string(self) -> SpyResult<String>;
    fn as_option<T>(self) -> SpyResult<Option<T>>
    where
        T: for<'py> FromPyObjectOwned<'py>;
    fn to_vec<T>(self) -> SpyResult<Vec<T>>
    where
        T: for<'py> FromPyObjectOwned<'py>;
    fn to_bytes(self) -> SpyResult<Vec<u8>>;
    fn to_hashmap<K, V>(self) -> SpyResult<HashMap<K, V>>
    where
        K: Eq + Hash + for<'py> FromPyObjectOwned<'py>,
        V: for<'py> FromPyObjectOwned<'py>;
    fn to_btreemap<K, V>(self) -> SpyResult<BTreeMap<K, V>>
    where
        K: Ord + for<'py> FromPyObjectOwned<'py>,
        V: for<'py> FromPyObjectOwned<'py>;
    fn len(self) -> SpyResult<usize>;
    fn is_empty(self) -> SpyResult<bool>;
    fn is_truthy(self) -> SpyResult<bool>;
}

impl SpyResultExt for SpyResult<SpyObject> {
    #[inline]
    fn attr(self, name: &str) -> SpyResult<SpyObject> {
        self?.attr(name)
    }

    #[inline]
    fn get_attr<R>(self, name: &str) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>,
    {
        self?.get_attr(name)
    }

    #[inline]
    fn at<K>(self, key: K) -> SpyResult<SpyObject>
    where
        K: for<'py> IntoPyObject<'py>,
    {
        self?.at(key)
    }

    #[inline]
    fn at_as<K, R>(self, key: K) -> SpyResult<R>
    where
        K: for<'py> IntoPyObject<'py>,
        R: for<'py> FromPyObjectOwned<'py>,
    {
        self?.at_as(key)
    }

    #[inline]
    fn slice(self, start: Option<isize>, stop: Option<isize>, step: Option<isize>) -> SpyResult<SpyObject> {
        self?.slice(start, stop, step)
    }

    #[inline]
    fn method<A>(self, name: &str, args: A) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
    {
        self?.method(name, args)
    }

    #[inline]
    fn method0(self, name: &str) -> SpyResult<SpyObject> {
        self?.method0(name)
    }

    #[inline]
    fn method_kw<A, V>(self, name: &str, args: A, kwargs: &[(&str, V)]) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
        V: Clone + for<'py> IntoPyObject<'py>,
    {
        self?.method_kw(name, args, kwargs)
    }

    #[inline]
    fn call_method<A, R>(self, name: &str, args: A) -> SpyResult<R>
    where
        A: for<'py> PyCallArgs<'py>,
        R: for<'py> FromPyObjectOwned<'py>,
    {
        self?.call_method(name, args)
    }

    #[inline]
    fn call_method0<R>(self, name: &str) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>,
    {
        self?.call_method0(name)
    }

    #[inline]
    fn call<A, R>(self, args: A) -> SpyResult<R>
    where
        A: for<'py> PyCallArgs<'py>,
        R: for<'py> FromPyObjectOwned<'py>,
    {
        self?.call(args)
    }

    #[inline]
    fn call_obj<A>(self, args: A) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
    {
        self?.call_obj(args)
    }

    #[inline]
    fn navigate(self, steps: &[SpyPathStep<'_>]) -> SpyResult<SpyObject> {
        self?.navigate(steps)
    }

    #[inline]
    fn extract<R>(self) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>,
    {
        self?.extract()
    }

    #[inline]
    fn as_bool(self) -> SpyResult<bool> {
        self?.as_bool()
    }

    #[inline]
    fn as_i32(self) -> SpyResult<i32> {
        self?.as_i32()
    }

    #[inline]
    fn as_i64(self) -> SpyResult<i64> {
        self?.as_i64()
    }

    #[inline]
    fn as_u64(self) -> SpyResult<u64> {
        self?.as_u64()
    }

    #[inline]
    fn as_usize(self) -> SpyResult<usize> {
        self?.as_usize()
    }

    #[inline]
    fn as_f32(self) -> SpyResult<f32> {
        self?.as_f32()
    }

    #[inline]
    fn as_f64(self) -> SpyResult<f64> {
        self?.as_f64()
    }

    #[inline]
    fn as_string(self) -> SpyResult<String> {
        self?.as_string()
    }

    #[inline]
    fn as_option<T>(self) -> SpyResult<Option<T>>
    where
        T: for<'py> FromPyObjectOwned<'py>,
    {
        self?.as_option()
    }

    #[inline]
    fn to_vec<T>(self) -> SpyResult<Vec<T>>
    where
        T: for<'py> FromPyObjectOwned<'py>,
    {
        self?.to_vec()
    }

    #[inline]
    fn to_bytes(self) -> SpyResult<Vec<u8>> {
        self?.to_bytes()
    }

    #[inline]
    fn to_hashmap<K, V>(self) -> SpyResult<HashMap<K, V>>
    where
        K: Eq + Hash + for<'py> FromPyObjectOwned<'py>,
        V: for<'py> FromPyObjectOwned<'py>,
    {
        self?.to_hashmap()
    }

    #[inline]
    fn to_btreemap<K, V>(self) -> SpyResult<BTreeMap<K, V>>
    where
        K: Ord + for<'py> FromPyObjectOwned<'py>,
        V: for<'py> FromPyObjectOwned<'py>,
    {
        self?.to_btreemap()
    }

    #[inline]
    fn len(self) -> SpyResult<usize> {
        self?.len()
    }

    #[inline]
    fn is_empty(self) -> SpyResult<bool> {
        self?.is_empty()
    }

    #[inline]
    fn is_truthy(self) -> SpyResult<bool> {
        self?.is_truthy()
    }
}

impl Clone for SpyObject {
    fn clone(&self) -> Self {
        SpyRuntime::with_gil(|py| Self {
            inner: self.inner.clone_ref(py),
        })
    }
}

impl fmt::Debug for SpyObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.repr() {
            Ok(r) => write!(f, "SpyObject({r})"),
            Err(e) => write!(f, "SpyObject(<repr error: {e}>)"),
        }
    }
}

impl fmt::Display for SpyObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.str_value() {
            Ok(s) => f.write_str(&s),
            Err(e) => write!(f, "<python str error: {e}>"),
        }
    }
}

impl<'py> IntoPyObject<'py> for SpyObject {
    type Target = PyAny;
    type Output = Bound<'py, PyAny>;
    type Error = Infallible;

    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {
        Ok(self.inner.into_bound(py))
    }
}

impl<'a, 'py> IntoPyObject<'py> for &'a SpyObject {
    type Target = PyAny;
    type Output = Borrowed<'a, 'py, PyAny>;
    type Error = Infallible;

    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {
        Ok(self.inner.bind_borrowed(py))
    }
}

impl<'a, 'py> FromPyObject<'a, 'py> for SpyObject {
    type Error = Infallible;

    fn extract(obj: Borrowed<'a, 'py, PyAny>) -> Result<Self, Self::Error> {
        Ok(Self::from_py_any(obj.to_owned().unbind()))
    }
}

impl IntoIterator for SpyObject {
    type Item = SpyObject;
    type IntoIter = std::vec::IntoIter<SpyObject>;

    fn into_iter(self) -> Self::IntoIter {
        unwrap_or_exit(self.iter_objects(), "<spy for-in>", "iter(SpyObject)").into_iter()
    }
}

impl IntoIterator for &SpyObject {
    type Item = SpyObject;
    type IntoIter = std::vec::IntoIter<SpyObject>;

    fn into_iter(self) -> Self::IntoIter {
        unwrap_or_exit(self.iter_objects(), "<spy for-in>", "iter(&SpyObject)").into_iter()
    }
}

macro_rules! impl_try_from_spy_object {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl TryFrom<&SpyObject> for $ty {
                type Error = RuntimeError;

                #[inline]
                fn try_from(obj: &SpyObject) -> Result<Self, Self::Error> {
                    obj.extract()
                }
            }

            impl TryFrom<SpyObject> for $ty {
                type Error = RuntimeError;

                #[inline]
                fn try_from(obj: SpyObject) -> Result<Self, Self::Error> {
                    obj.extract()
                }
            }
        )+
    };
}

impl_try_from_spy_object!(bool, i32, i64, u64, usize, f32, f64, String);

/// Handle to an imported Python module.
pub struct SpyModule {
    name: String,
    inner: Py<PyModule>,
}

impl SpyModule {
    /// Returns the dotted module name (e.g. `"pandas"` or `"os.path"`).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns a reference to the underlying `Py<PyModule>`.
    pub fn as_py(&self) -> &Py<PyModule> {
        &self.inner
    }

    /// Converts this module handle into a generic `SpyObject`.
    pub fn as_object(&self) -> SpyObject {
        SpyRuntime::with_gil(|py| SpyObject::from_py_any(self.inner.clone_ref(py).into_any()))
    }

    /// Binds a function or class from this module into a fast reusable [`SpyCallable`].
    pub fn bind_fn(&self, fn_name: &str) -> SpyResult<SpyCallable> {
        SpyRuntime::try_with_gil(|py| {
            let func = self.inner.bind(py).getattr(fn_name)?;
            Ok(SpyCallable::from_py_any(func.unbind()))
        })
    }

    /// Reads an attribute (function, class, constant, submodule) as a `SpyObject`.
    pub fn get(&self, attr_name: &str) -> SpyResult<SpyObject> {
        SpyRuntime::try_with_gil(|py| {
            let val = self.inner.bind(py).getattr(attr_name)?;
            Ok(SpyObject::from_py_any(val.unbind()))
        })
    }

    /// Reads and extracts a module attribute directly into a Rust type `R`.
    pub fn attr<R>(&self, attr_name: &str) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            self.inner
                .bind(py)
                .getattr(attr_name)?
                .extract::<R>()
                .map_err(|e| -> PyErr { e.into() })
        })
    }

    /// Calls a module function with positional arguments and extracts the return value as `R`.
    #[inline]
    pub fn call<A, R>(&self, fn_name: &str, args: A) -> SpyResult<R>
    where
        A: for<'py> PyCallArgs<'py>,
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            self.inner
                .bind(py)
                .getattr(fn_name)?
                .call1(args)?
                .extract::<R>()
                .map_err(|e| -> PyErr { e.into() })
        })
    }

    /// Calls a zero-argument module function and extracts the return value as `R`.
    #[inline]
    pub fn call0<R>(&self, fn_name: &str) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            self.inner
                .bind(py)
                .getattr(fn_name)?
                .call0()?
                .extract::<R>()
                .map_err(|e| -> PyErr { e.into() })
        })
    }

    /// Calls a module function with positional arguments and returns a `SpyObject`.
    #[inline]
    pub fn call_obj<A>(&self, fn_name: &str, args: A) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            let res = self.inner.bind(py).getattr(fn_name)?.call1(args)?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }

    /// Calls a module function with positional and keyword arguments, returning a `SpyObject`.
    pub fn call_kw<A, V>(&self, fn_name: &str, args: A, kwargs: &[(&str, V)]) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
        V: Clone + for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            let dict = PyDict::new(py);
            for (k, v) in kwargs {
                dict.set_item(*k, v.clone())?;
            }
            let func = self.inner.bind(py).getattr(fn_name)?;
            let res = call_with_optional_kwargs(&func, args, &dict)?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }

    /// Instantiates a Python class defined in this module.
    pub fn instantiate<A>(&self, class_name: &str, args: A) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
    {
        self.call_obj(class_name, args)
    }

    /// Instantiates a Python class defined in this module with no arguments.
    pub fn instantiate0(&self, class_name: &str) -> SpyResult<SpyObject> {
        SpyRuntime::try_with_gil(|py| {
            let res = self.inner.bind(py).getattr(class_name)?.call0()?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }
}

fn call_with_optional_kwargs<'py, A: PyCallArgs<'py>>(
    callable: &Bound<'py, PyAny>,
    args: A,
    kwargs: &Bound<'py, PyDict>,
) -> PyResult<Bound<'py, PyAny>> {
    if kwargs.is_empty() {
        callable.call1(args)
    } else {
        callable.call(args, Some(kwargs))
    }
}

impl Clone for SpyModule {
    fn clone(&self) -> Self {
        SpyRuntime::with_gil(|py| Self {
            name: self.name.clone(),
            inner: self.inner.clone_ref(py),
        })
    }
}

impl fmt::Debug for SpyModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SpyModule({:?})", self.name)
    }
}

impl<'py> IntoPyObject<'py> for SpyModule {
    type Target = PyModule;
    type Output = Bound<'py, PyModule>;
    type Error = Infallible;

    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {
        Ok(self.inner.into_bound(py))
    }
}

impl<'a, 'py> IntoPyObject<'py> for &'a SpyModule {
    type Target = PyModule;
    type Output = Borrowed<'a, 'py, PyModule>;
    type Error = Infallible;

    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {
        Ok(self.inner.bind_borrowed(py))
    }
}

/// Static lock-free module binding backed by [`PyOnceLock`], emitted by `spy-codegen`
/// for `use python::...;` declarations.
pub struct LazyPyModule {
    module_name: &'static str,
    cached: PyOnceLock<Py<PyModule>>,
}

impl LazyPyModule {
    /// Creates a compile-time static module handle for a dotted Python module path.
    pub const fn new(module_name: &'static str) -> Self {
        Self {
            module_name,
            cached: PyOnceLock::new(),
        }
    }

    /// Returns the dotted module name.
    #[inline]
    pub const fn name(&self) -> &'static str {
        self.module_name
    }

    /// Imports (or loads lock-free from `PyOnceLock`) a GIL-bound reference to the module.
    #[inline]
    pub fn bind<'a, 'py>(&'a self, py: Python<'py>) -> SpyResult<&'a Bound<'py, PyModule>> {
        let module = self.cached.get_or_try_init(py, || {
            let imported = PyModule::import(py, self.module_name)
                .map_err(|err| build_import_error(py, self.module_name, err))?;
            let unbound = imported.unbind();
            let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
            guard
                .entry(self.module_name.to_owned())
                .or_insert_with(|| unbound.clone_ref(py));
            Ok::<_, RuntimeError>(unbound)
        })?;
        Ok(module.bind(py))
    }

    /// Returns an owned [`SpyModule`] handle backed by this lock-free cache.
    pub fn module(&self) -> SpyResult<SpyModule> {
        SpyRuntime::with_gil(|py| {
            let bound = self.bind(py)?;
            Ok(SpyModule {
                name: self.module_name.to_owned(),
                inner: bound.clone().unbind(),
            })
        })
    }

    /// Binds a function or class from this module into a reusable [`SpyCallable`].
    pub fn bind_fn(&self, fn_name: &str) -> SpyResult<SpyCallable> {
        SpyRuntime::with_gil(|py| {
            let m = self.bind(py)?;
            let func = m
                .getattr(fn_name)
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
            Ok(SpyCallable::from_py_any(func.unbind()))
        })
    }

    #[inline]
    pub fn get(&self, attr_name: &str) -> SpyResult<SpyObject> {
        SpyRuntime::with_gil(|py| {
            let m = self.bind(py)?;
            let val = m
                .getattr(attr_name)
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
            Ok(SpyObject::from_py_any(val.unbind()))
        })
    }

    #[inline]
    pub fn attr<R>(&self, attr_name: &str) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::with_gil(|py| {
            let m = self.bind(py)?;
            m.getattr(attr_name)
                .and_then(|v| v.extract::<R>().map_err(Into::into))
                .map_err(|err| RuntimeError::from_py_err(py, err))
        })
    }

    #[inline]
    pub fn call<A, R>(&self, fn_name: &str, args: A) -> SpyResult<R>
    where
        A: for<'py> PyCallArgs<'py>,
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::with_gil(|py| {
            let m = self.bind(py)?;
            m.getattr(fn_name)
                .and_then(|f| f.call1(args))
                .and_then(|v| v.extract::<R>().map_err(Into::into))
                .map_err(|err| RuntimeError::from_py_err(py, err))
        })
    }

    #[inline]
    pub fn call0<R>(&self, fn_name: &str) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::with_gil(|py| {
            let m = self.bind(py)?;
            m.getattr(fn_name)
                .and_then(|f| f.call0())
                .and_then(|v| v.extract::<R>().map_err(Into::into))
                .map_err(|err| RuntimeError::from_py_err(py, err))
        })
    }

    #[inline]
    pub fn call_obj<A>(&self, fn_name: &str, args: A) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
    {
        SpyRuntime::with_gil(|py| {
            let m = self.bind(py)?;
            let res = m
                .getattr(fn_name)
                .and_then(|f| f.call1(args))
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }

    pub fn call_kw<A, V>(&self, fn_name: &str, args: A, kwargs: &[(&str, V)]) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
        V: Clone + for<'py> IntoPyObject<'py>,
    {
        SpyRuntime::with_gil(|py| {
            let m = self.bind(py)?;
            let dict = PyDict::new(py);
            for (k, v) in kwargs {
                dict.set_item(*k, v.clone())
                    .map_err(|err| RuntimeError::from_py_err(py, err))?;
            }
            let func = m
                .getattr(fn_name)
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
            let res = call_with_optional_kwargs(&func, args, &dict)
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }

    #[inline]
    pub fn instantiate<A>(&self, class_name: &str, args: A) -> SpyResult<SpyObject>
    where
        A: for<'py> PyCallArgs<'py>,
    {
        self.call_obj(class_name, args)
    }

    #[inline]
    pub fn instantiate0(&self, class_name: &str) -> SpyResult<SpyObject> {
        SpyRuntime::with_gil(|py| {
            let m = self.bind(py)?;
            let res = m
                .getattr(class_name)
                .and_then(|f| f.call0())
                .map_err(|err| RuntimeError::from_py_err(py, err))?;
            Ok(SpyObject::from_py_any(res.unbind()))
        })
    }
}

impl fmt::Debug for LazyPyModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LazyPyModule({:?})", self.module_name)
    }
}

/// Imports a Python module, returning a cached handle when already imported.
///
/// Always acquires the Python GIL *before* locking `MODULE_CACHE` so lock ordering
/// stays consistent (`GIL -> MODULE_CACHE`) across all threads and [`LazyPyModule::bind`].
pub fn import_module(module_name: &str) -> SpyResult<SpyModule> {
    SpyRuntime::with_gil(|py| {
        {
            let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = guard.get(module_name) {
                return Ok(SpyModule {
                    name: module_name.to_owned(),
                    inner: cached.clone_ref(py),
                });
            }
        }

        let imported = PyModule::import(py, module_name)
            .map_err(|err| build_import_error(py, module_name, err))?
            .unbind();

        let stored = {
            let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
            guard
                .entry(module_name.to_owned())
                .or_insert_with(|| imported.clone_ref(py))
                .clone_ref(py)
        };

        Ok(SpyModule {
            name: module_name.to_owned(),
            inner: stored,
        })
    })
}

/// Imports a Python module directly without consulting or updating the SPY module cache.
pub fn import_module_uncached(module_name: &str) -> SpyResult<SpyModule> {
    SpyRuntime::with_gil(|py| match PyModule::import(py, module_name) {
        Ok(module) => Ok(SpyModule {
            name: module_name.to_owned(),
            inner: module.unbind(),
        }),
        Err(err) => Err(build_import_error(py, module_name, err)),
    })
}

/// Eagerly imports and caches a slice of module names.
pub fn preload_modules(modules: &[&str]) -> SpyResult<()> {
    for module_name in modules {
        import_module(module_name)?;
    }
    Ok(())
}

/// Eagerly imports and caches modules, printing a formatted diagnostic and exiting on failure.
pub fn preload_or_exit(modules: &[&str]) {
    if let Err(err) = preload_modules(modules) {
        eprintln!("spy runtime error: {err}");
        std::process::exit(1);
    }
}

/// Eagerly initializes a slice of static [`LazyPyModule`] bindings inside a single GIL acquisition.
pub fn preload_lazy_modules(modules: &[&LazyPyModule]) -> SpyResult<()> {
    SpyRuntime::with_gil(|py| {
        for m in modules {
            let _ = m.bind(py)?;
        }
        Ok(())
    })
}

/// Eagerly initializes static [`LazyPyModule`] bindings, printing a formatted error and exiting on failure.
pub fn preload_lazy_or_exit(modules: &[&LazyPyModule]) {
    if let Err(err) = preload_lazy_modules(modules) {
        eprintln!("spy runtime error: {err}");
        std::process::exit(1);
    }
}

/// Evaluates inline Python source code as a named module (useful for embedded helpers and tests).
pub fn eval_module_code(
    code: &std::ffi::CStr,
    file_name: &std::ffi::CStr,
    module_name: &str,
) -> SpyResult<SpyModule> {
    SpyRuntime::try_with_gil(|py| {
        let mod_cstr = std::ffi::CString::new(module_name).map_err(|e| {
            pyo3::exceptions::PyValueError::new_err(format!("invalid module name: {e}"))
        })?;
        let module = PyModule::from_code(py, code, file_name, &mod_cstr)?;
        Ok(SpyModule {
            name: module_name.to_owned(),
            inner: module.unbind(),
        })
    })
}

/// Returns the sorted list of module names currently stored in SPY's module cache.
pub fn cached_module_names() -> Vec<String> {
    let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    let mut names: Vec<String> = guard.keys().cloned().collect();
    names.sort();
    names
}

/// Clears SPY's cached `SpyModule` handles (primarily for tests).
///
/// Moves the map out before dropping `Py<PyModule>` handles so `MODULE_CACHE` is never held
/// while PyO3 decrements Python refcounts.
pub fn clear_module_cache() {
    let drained = {
        let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    };
    if !drained.is_empty() {
        SpyRuntime::with_gil(|_py| drop(drained));
    }
}

/// Builds a Python `list` (`SpyResult<SpyObject>`) from heterogeneous Rust expressions.
#[macro_export]
macro_rules! py_list {
    () => {
        Ok::<$crate::SpyObject, $crate::RuntimeError>($crate::SpyObject::new_list())
    };
    ($($item:expr),+ $(,)?) => {
        $crate::SpyRuntime::session(|__spy_sess| {
            let list = __spy_sess.list();
            $(
                $crate::pyo3::types::PyListMethods::append(&list, $item)?;
            )+
            Ok($crate::SpyObject::from_py_any(
                $crate::pyo3::BoundObject::into_any(list).unbind(),
            ))
        })
    };
}

/// Builds a Python `dict` (`SpyResult<SpyObject>`) from heterogeneous `"key" => value` entries.
#[macro_export]
macro_rules! py_dict {
    () => {
        Ok::<$crate::SpyObject, $crate::RuntimeError>($crate::SpyObject::new_dict())
    };
    ($($key:expr => $val:expr),+ $(,)?) => {
        $crate::SpyRuntime::session(|__spy_sess| {
            let dict = __spy_sess.dict();
            $(
                $crate::pyo3::types::PyDictMethods::set_item(&dict, $key, $val)?;
            )+
            Ok($crate::SpyObject::from_py_any(
                $crate::pyo3::BoundObject::into_any(dict).unbind(),
            ))
        })
    };
}

/// Builds a Python `tuple` (`SpyResult<SpyObject>`) from heterogeneous Rust expressions.
#[macro_export]
macro_rules! py_tuple {
    () => {
        $crate::SpyRuntime::session(|__spy_sess| {
            let tup = __spy_sess.make_tuple(&[])?;
            Ok(__spy_sess.wrap(tup))
        })
    };
    ($($item:expr),+ $(,)?) => {
        $crate::SpyRuntime::session(|__spy_sess| {
            let items = [$(__spy_sess.val(&($item))?),+];
            let tup = __spy_sess.make_tuple(&items)?;
            Ok(__spy_sess.wrap(tup))
        })
    };
}

/// Implements two-way Rust struct <-> Python `dict` / object interoperability (`SpyToPy`,
/// `IntoPyObject`, and `FromPyObject`) for a named Rust struct.
///
/// ```ignore
/// struct User {
///     name: String,
///     age: i64,
///     scores: Vec<f64>,
/// }
/// spy_runtime::impl_spy_record!(User { name: String, age: i64, scores: Vec<f64> });
/// ```
#[macro_export]
macro_rules! impl_spy_record {
    ($name:ident { $($field:ident : $ty:ty),+ $(,)? }) => {
        impl $crate::SpyToPy for $name {
            fn to_spy_py<'py>(
                &self,
                py: $crate::pyo3::Python<'py>,
            ) -> $crate::SpyResult<$crate::pyo3::Bound<'py, $crate::pyo3::types::PyAny>> {
                let dict = $crate::pyo3::types::PyDict::new(py);
                $(
                    let val = $crate::SpyToPy::to_spy_py(&self.$field, py)?;
                    $crate::pyo3::types::PyDictMethods::set_item(&dict, stringify!($field), val)
                        .map_err(|err| $crate::RuntimeError::from_py_err(py, err))?;
                )+
                Ok($crate::pyo3::BoundObject::into_any(dict))
            }
        }

        impl<'py> $crate::pyo3::IntoPyObject<'py> for $name {
            type Target = $crate::pyo3::types::PyAny;
            type Output = $crate::pyo3::Bound<'py, $crate::pyo3::types::PyAny>;
            type Error = $crate::pyo3::PyErr;

            fn into_pyobject(
                self,
                py: $crate::pyo3::Python<'py>,
            ) -> Result<Self::Output, Self::Error> {
                $crate::SpyToPy::to_spy_py(&self, py).map_err(|err| {
                    $crate::pyo3::exceptions::PyRuntimeError::new_err(err.to_string())
                })
            }
        }

        impl<'py> $crate::pyo3::IntoPyObject<'py> for &$name {
            type Target = $crate::pyo3::types::PyAny;
            type Output = $crate::pyo3::Bound<'py, $crate::pyo3::types::PyAny>;
            type Error = $crate::pyo3::PyErr;

            fn into_pyobject(
                self,
                py: $crate::pyo3::Python<'py>,
            ) -> Result<Self::Output, Self::Error> {
                $crate::SpyToPy::to_spy_py(self, py).map_err(|err| {
                    $crate::pyo3::exceptions::PyRuntimeError::new_err(err.to_string())
                })
            }
        }

        impl<'a, 'py> $crate::pyo3::FromPyObject<'a, 'py> for $name {
            type Error = $crate::pyo3::PyErr;

            fn extract(
                obj: $crate::pyo3::Borrowed<'a, 'py, $crate::pyo3::types::PyAny>,
            ) -> Result<Self, Self::Error> {
                let bound = obj.to_owned();
                Ok(Self {
                    $(
                        $field: $crate::extract_record_field::<$ty>(&bound, stringify!($field))?,
                    )+
                })
            }
        }
    };
}

fn build_import_error(py: Python<'_>, module_name: &str, err: PyErr) -> RuntimeError {
    let reason = err
        .value(py)
        .str()
        .map(|s| s.to_string())
        .unwrap_or_else(|_| err.to_string());
    let (python_executable, python_version) = match PyModule::import(py, "sys") {
        Ok(sys) => {
            let exe = sys
                .getattr("executable")
                .and_then(|v| v.extract::<String>())
                .unwrap_or_else(|_| "<unknown>".to_owned());
            let ver = sys
                .getattr("version")
                .and_then(|v| v.extract::<String>())
                .map(|v| v.split_whitespace().next().unwrap_or("").to_owned())
                .unwrap_or_else(|_| "<unknown>".to_owned());
            (exe, ver)
        }
        Err(_) => ("<unknown>".to_owned(), "<unknown>".to_owned()),
    };

    let root_pkg = module_name.split('.').next().unwrap_or(module_name);
    let hint = format!(
        "ensure `{root_pkg}` is installed in `{python_executable}` (e.g. `pip install {root_pkg}` or `uv pip install {root_pkg}`), or set `PYO3_PYTHON` / activate the target virtual environment"
    );

    RuntimeError::ImportFailed {
        module: module_name.to_owned(),
        python_executable,
        python_version,
        reason,
        hint,
    }
}

pub(crate) fn extract_py_err_details(py: Python<'_>, err: PyErr) -> (String, String, Option<String>) {
    let exc_type = err
        .get_type(py)
        .name()
        .map(|n| n.to_string())
        .unwrap_or_else(|_| "PythonException".to_owned());
    let message = err
        .value(py)
        .str()
        .map(|s| s.to_string())
        .unwrap_or_else(|_| err.to_string());

    let traceback = format_traceback(py, &err);
    (exc_type, message, traceback)
}

fn format_traceback(py: Python<'_>, err: &PyErr) -> Option<String> {
    let tb_mod = PyModule::import(py, "traceback").ok()?;
    let tb_obj = err.traceback(py)?;
    let lines: Vec<String> = tb_mod
        .getattr("format_tb")
        .ok()?
        .call1((tb_obj,))
        .ok()?
        .extract()
        .ok()?;
    let joined = lines.concat();
    let trimmed = joined.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

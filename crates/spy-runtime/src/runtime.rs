use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt;
use std::hash::Hash;
use std::sync::{Mutex, OnceLock};

use pyo3::call::PyCallArgs;
use pyo3::conversion::FromPyObjectOwned;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyAny, PyDict, PyList, PyModule, PySlice};
use pyo3::BoundObject;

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

fn cache() -> &'static Mutex<HashMap<String, Py<PyModule>>> {
    MODULE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Core CPython lifecycle and GIL controller backed by PyO3.
pub struct SpyRuntime;

impl SpyRuntime {
    /// Ensures the embedded CPython interpreter is initialized and returns runtime info.
    pub fn initialize() -> SpyResult<RuntimeInfo> {
        Python::initialize();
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
    #[inline]
    pub fn with_gil<F, R>(f: F) -> R
    where
        F: for<'py> FnOnce(Python<'py>) -> R,
    {
        Python::initialize();
        Python::attach(f)
    }

    /// Attaches to the Python GIL and translates any `PyErr` into `RuntimeError`.
    #[inline]
    pub fn try_with_gil<F, R>(f: F) -> SpyResult<R>
    where
        F: for<'py> FnOnce(Python<'py>) -> PyResult<R>,
    {
        Self::with_gil(|py| f(py).map_err(|err| RuntimeError::from_py_err(py, err)))
    }

    /// Executes a batched [`SpySession`] holding the GIL once for multiple Python operations.
    #[inline]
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
    pub fn bind_lazy(self, lazy: &'py LazyPyModule) -> SpyResult<&'py Bound<'py, PyModule>> {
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

    /// Extracts this Python object into a Rust value.
    #[inline]
    pub fn extract<R>(&self) -> SpyResult<R>
    where
        R: for<'py> FromPyObjectOwned<'py>,
    {
        SpyRuntime::try_with_gil(|py| {
            self.inner
                .bind(py)
                .extract::<R>()
                .map_err(|e| -> PyErr { e.into() })
        })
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

    /// Convenience conversion to `i64`.
    pub fn as_i64(&self) -> SpyResult<i64> {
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

    /// Extracts an iterable Python sequence into a `Vec<T>`.
    pub fn to_vec<T>(&self) -> SpyResult<Vec<T>>
    where
        T: for<'py> FromPyObjectOwned<'py>,
    {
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
    fn as_i64(self) -> SpyResult<i64>;
    fn as_f64(self) -> SpyResult<f64>;
    fn as_string(self) -> SpyResult<String>;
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
    fn as_i64(self) -> SpyResult<i64> {
        self?.as_i64()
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
    pub fn bind<'py>(&'py self, py: Python<'py>) -> SpyResult<&'py Bound<'py, PyModule>> {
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
pub fn import_module(module_name: &str) -> SpyResult<SpyModule> {
    Python::initialize();

    {
        let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = guard.get(module_name) {
            let cloned = Python::attach(|py| cached.clone_ref(py));
            return Ok(SpyModule {
                name: module_name.to_owned(),
                inner: cloned,
            });
        }
    }

    let imported = import_module_uncached(module_name)?;
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    let stored = Python::attach(|py| {
        guard
            .entry(module_name.to_owned())
            .or_insert_with(|| imported.inner.clone_ref(py))
            .clone_ref(py)
    });

    Ok(SpyModule {
        name: module_name.to_owned(),
        inner: stored,
    })
}

/// Imports a Python module directly without consulting or updating the SPY module cache.
pub fn import_module_uncached(module_name: &str) -> SpyResult<SpyModule> {
    Python::initialize();
    Python::attach(|py| match PyModule::import(py, module_name) {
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
pub fn clear_module_cache() {
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.clear();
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

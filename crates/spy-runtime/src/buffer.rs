//! Zero-copy Rust <-> Python numeric buffers backed by PEP 3118 (`__getbuffer__`),
//! the NumPy `__array_interface__`, and the Arrow C Data Interface (`__arrow_c_array__`).
//!
//! Because ownership of the underlying `Vec<T>` is shared via an immutable `Arc<Vec<T>>`,
//! handing a Rust vector to NumPy, Pandas, Polars, or Python `memoryview` transfers **0 bytes**
//! (O(1) time, 0 extra data RAM) and stays 100% memory-safe for as long as Python holds a view.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::{self, NonNull};
use std::sync::Arc;

use pyo3::buffer::{Element, PyBuffer};
use pyo3::exceptions::PyBufferError;
use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyAny, PyDict, PyList, PyTuple};

use crate::{RuntimeError, SpyResult, SpyToPy};

/// Marker trait for primitive numeric element types supported by zero-copy [`SpyArray`].
pub trait SpyBufferElem: Copy + Send + Sync + Element + 'static {
    const PEP3118_FMT: &'static CStr;
    const ARROW_FMT: &'static CStr;
    const TYPESTR: &'static str;

    fn wrap_arc(data: Arc<Vec<Self>>) -> SpyArrayInner;
}

#[cfg(target_endian = "little")]
const END_I64: &str = "<i8";
#[cfg(target_endian = "big")]
const END_I64: &str = ">i8";

#[cfg(target_endian = "little")]
const END_U64: &str = "<u8";
#[cfg(target_endian = "big")]
const END_U64: &str = ">u8";

#[cfg(target_endian = "little")]
const END_I32: &str = "<i4";
#[cfg(target_endian = "big")]
const END_I32: &str = ">i4";

#[cfg(target_endian = "little")]
const END_F32: &str = "<f4";
#[cfg(target_endian = "big")]
const END_F32: &str = ">f4";

#[cfg(target_endian = "little")]
const END_F64: &str = "<f8";
#[cfg(target_endian = "big")]
const END_F64: &str = ">f8";

// ---- Arrow C Data Interface structs (stable ABI, zero external dependencies) ----

#[repr(C)]
struct ArrowSchema {
    format: *const c_char,
    name: *const c_char,
    metadata: *const c_char,
    flags: i64,
    n_children: i64,
    children: *mut *mut ArrowSchema,
    dictionary: *mut ArrowSchema,
    release: Option<unsafe extern "C" fn(*mut ArrowSchema)>,
    private_data: *mut c_void,
}

#[repr(C)]
struct ArrowArray {
    length: i64,
    null_count: i64,
    offset: i64,
    n_buffers: i64,
    n_children: i64,
    buffers: *mut *const c_void,
    children: *mut *mut ArrowArray,
    dictionary: *mut ArrowArray,
    release: Option<unsafe extern "C" fn(*mut ArrowArray)>,
    private_data: *mut c_void,
}

struct ArrowArrayPrivate<T> {
    _owner: Arc<Vec<T>>,
    buffers: [*const c_void; 2],
}

unsafe extern "C" fn release_arrow_schema(schema: *mut ArrowSchema) {
    if !schema.is_null() {
        // SAFETY: `schema` is a valid ArrowSchema whose `format` and `name` are static CStrs.
        unsafe { (*schema).release = None };
    }
}

unsafe extern "C" fn release_arrow_array<T>(array: *mut ArrowArray) {
    if array.is_null() {
        return;
    }
    // SAFETY: `private_data` was produced by `Box::into_raw(Box::new(ArrowArrayPrivate<T>))`.
    unsafe {
        let priv_ptr = (*array).private_data.cast::<ArrowArrayPrivate<T>>();
        if !priv_ptr.is_null() {
            drop(Box::from_raw(priv_ptr));
            (*array).private_data = ptr::null_mut();
        }
        (*array).release = None;
    }
}

unsafe extern "C" fn destroy_schema_capsule(capsule: *mut ffi::PyObject) {
    // SAFETY: called by CPython GC for capsules tagged `"arrow_schema"`.
    unsafe {
        let ptr = ffi::PyCapsule_GetPointer(capsule, c"arrow_schema".as_ptr()).cast::<ArrowSchema>();
        if ptr.is_null() {
            ffi::PyErr_Clear();
            return;
        }
        if let Some(rel) = (*ptr).release {
            rel(ptr);
        }
        drop(Box::from_raw(ptr));
    }
}

unsafe extern "C" fn destroy_array_capsule(capsule: *mut ffi::PyObject) {
    // SAFETY: called by CPython GC for capsules tagged `"arrow_array"`.
    unsafe {
        let ptr = ffi::PyCapsule_GetPointer(capsule, c"arrow_array".as_ptr()).cast::<ArrowArray>();
        if ptr.is_null() {
            ffi::PyErr_Clear();
            return;
        }
        if let Some(rel) = (*ptr).release {
            rel(ptr);
        }
        drop(Box::from_raw(ptr));
    }
}

fn export_arrow_c_array<'py, T: SpyBufferElem>(
    py: Python<'py>,
    data: &Arc<Vec<T>>,
) -> PyResult<Bound<'py, PyTuple>> {
    let data_ptr = if data.is_empty() {
        NonNull::<T>::dangling().as_ptr().cast::<c_void>()
    } else {
        data.as_ptr().cast::<c_void>()
    };

    let mut priv_box = Box::new(ArrowArrayPrivate {
        _owner: Arc::clone(data),
        buffers: [ptr::null(), data_ptr],
    });
    let buffers_ptr = priv_box.buffers.as_mut_ptr();
    let priv_raw = Box::into_raw(priv_box).cast::<c_void>();

    let schema = Box::into_raw(Box::new(ArrowSchema {
        format: T::ARROW_FMT.as_ptr(),
        name: c"".as_ptr(),
        metadata: ptr::null(),
        flags: 0,
        n_children: 0,
        children: ptr::null_mut(),
        dictionary: ptr::null_mut(),
        release: Some(release_arrow_schema),
        private_data: ptr::null_mut(),
    }));

    let array = Box::into_raw(Box::new(ArrowArray {
        length: data.len() as i64,
        null_count: 0,
        offset: 0,
        n_buffers: 2,
        n_children: 0,
        buffers: buffers_ptr,
        children: ptr::null_mut(),
        dictionary: ptr::null_mut(),
        release: Some(release_arrow_array::<T>),
        private_data: priv_raw,
    }));

    // SAFETY: newly allocated `schema` and `array` shells are handed to PyCapsule destructors.
    unsafe {
        let s_cap = ffi::PyCapsule_New(
            schema.cast::<c_void>(),
            c"arrow_schema".as_ptr(),
            Some(destroy_schema_capsule),
        );
        if s_cap.is_null() {
            drop(Box::from_raw(schema));
            release_arrow_array::<T>(array);
            drop(Box::from_raw(array));
            return Err(PyErr::fetch(py));
        }
        let a_cap = ffi::PyCapsule_New(
            array.cast::<c_void>(),
            c"arrow_array".as_ptr(),
            Some(destroy_array_capsule),
        );
        if a_cap.is_null() {
            ffi::Py_DECREF(s_cap);
            release_arrow_array::<T>(array);
            drop(Box::from_raw(array));
            return Err(PyErr::fetch(py));
        }
        let s_bound = Bound::from_owned_ptr(py, s_cap);
        let a_bound = Bound::from_owned_ptr(py, a_cap);
        PyTuple::new(py, [s_bound, a_bound])
    }
}

#[inline]
unsafe fn fill_pep3118_view<T: SpyBufferElem>(
    obj_ptr: *mut ffi::PyObject,
    data: &[T],
    shape: &[ffi::Py_ssize_t; 1],
    strides: &[ffi::Py_ssize_t; 1],
    view: *mut ffi::Py_buffer,
    flags: c_int,
) -> PyResult<()> {
    if view.is_null() {
        return Err(PyBufferError::new_err("null Py_buffer view"));
    }
    if (flags & ffi::PyBUF_WRITABLE) != 0 {
        return Err(PyBufferError::new_err("SPY zero-copy buffer is read-only"));
    }
    let itemsize = std::mem::size_of::<T>() as ffi::Py_ssize_t;
    let byte_len = (data.len() as ffi::Py_ssize_t) * itemsize;
    let buf_ptr = if data.is_empty() {
        NonNull::<T>::dangling().as_ptr().cast::<c_void>()
    } else {
        data.as_ptr().cast_mut().cast::<c_void>()
    };

    // SAFETY: caller holds the GIL and `obj_ptr` owns `data`, `shape`, and `strides` in place.
    unsafe {
        (*view).obj = obj_ptr;
        ffi::Py_INCREF(obj_ptr);
        (*view).buf = buf_ptr;
        (*view).len = byte_len;
        (*view).itemsize = itemsize;
        (*view).readonly = 1;
        (*view).ndim = 1;
        (*view).format = if (flags & ffi::PyBUF_FORMAT) != 0 {
            T::PEP3118_FMT.as_ptr().cast_mut()
        } else {
            ptr::null_mut()
        };
        (*view).shape = if (flags & ffi::PyBUF_ND) != 0 {
            shape.as_ptr().cast_mut()
        } else {
            ptr::null_mut()
        };
        (*view).strides = if (flags & ffi::PyBUF_STRIDES) != 0 {
            strides.as_ptr().cast_mut()
        } else {
            ptr::null_mut()
        };
        (*view).suboffsets = ptr::null_mut();
        (*view).internal = ptr::null_mut();
    }
    Ok(())
}

fn build_array_interface<'py, T: SpyBufferElem>(
    py: Python<'py>,
    data: &[T],
) -> PyResult<Bound<'py, PyDict>> {
    let ptr_addr = if data.is_empty() {
        NonNull::<T>::dangling().as_ptr() as usize
    } else {
        data.as_ptr() as usize
    };
    let d = PyDict::new(py);
    d.set_item("shape", (data.len(),))?;
    d.set_item("typestr", T::TYPESTR)?;
    d.set_item("data", (ptr_addr, true))?;
    d.set_item("version", 3)?;
    Ok(d)
}

#[allow(unsafe_op_in_unsafe_fn)]
mod py_buffers {
    use super::*;

    macro_rules! define_py_buffer {
        ($cls:ident, $ty:ty, $to_py_item:expr) => {
            #[pyclass(frozen, module = "spy_runtime")]
            pub(super) struct $cls {
                data: Arc<Vec<$ty>>,
                shape: [ffi::Py_ssize_t; 1],
                strides: [ffi::Py_ssize_t; 1],
            }

            impl $cls {
                #[inline]
                pub(super) fn new(data: Arc<Vec<$ty>>) -> Self {
                    let len = data.len() as ffi::Py_ssize_t;
                    Self {
                        data,
                        shape: [len],
                        strides: [std::mem::size_of::<$ty>() as ffi::Py_ssize_t],
                    }
                }
            }

            #[pymethods]
            impl $cls {
                fn __len__(&self) -> usize {
                    self.data.len()
                }

                #[getter]
                fn __array_interface__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
                    build_array_interface(py, &self.data)
                }

                #[pyo3(signature = (requested_schema=None))]
                fn __arrow_c_array__<'py>(
                    &self,
                    py: Python<'py>,
                    requested_schema: Option<Bound<'py, PyAny>>,
                ) -> PyResult<Bound<'py, PyTuple>> {
                    let _ = requested_schema;
                    export_arrow_c_array(py, &self.data)
                }

                fn tolist<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
                    // SAFETY: pre-sized list populated at every index `0..len` before returning.
                    unsafe {
                        let n = self.data.len();
                        let list_ptr = ffi::PyList_New(n as ffi::Py_ssize_t);
                        if list_ptr.is_null() {
                            return Err(PyErr::fetch(py));
                        }
                        let conv: unsafe fn($ty) -> *mut ffi::PyObject = $to_py_item;
                        for (idx, &v) in self.data.iter().enumerate() {
                            let item = conv(v);
                            if item.is_null() {
                                ffi::Py_DECREF(list_ptr);
                                return Err(PyErr::fetch(py));
                            }
                            ffi::PyList_SET_ITEM(list_ptr, idx as ffi::Py_ssize_t, item);
                        }
                        Ok(Bound::from_owned_ptr(py, list_ptr).cast_into_unchecked())
                    }
                }

                unsafe fn __getbuffer__(
                    slf: PyRef<'_, Self>,
                    view: *mut ffi::Py_buffer,
                    flags: c_int,
                ) -> PyResult<()> {
                    // SAFETY: `slf` stays alive until `PyBuffer_Release` decrements `view.obj`.
                    unsafe {
                        fill_pep3118_view(
                            slf.as_ptr(),
                            &slf.data,
                            &slf.shape,
                            &slf.strides,
                            view,
                            flags,
                        )
                    }
                }

                unsafe fn __releasebuffer__(&self, _view: *mut ffi::Py_buffer) {}
            }
        };
    }

    define_py_buffer!(SpyBufferI64, i64, |v| ffi::PyLong_FromLongLong(v));
    define_py_buffer!(SpyBufferU64, u64, |v| ffi::PyLong_FromUnsignedLongLong(v));
    define_py_buffer!(SpyBufferI32, i32, |v| ffi::PyLong_FromLong(v as std::ffi::c_long));
    define_py_buffer!(SpyBufferF32, f32, |v| ffi::PyFloat_FromDouble(v as f64));
    define_py_buffer!(SpyBufferF64, f64, |v| ffi::PyFloat_FromDouble(v));
    define_py_buffer!(SpyBufferU8, u8, |v| ffi::PyLong_FromUnsignedLong(v as std::ffi::c_ulong));
}

use py_buffers::{
    SpyBufferF32, SpyBufferF64, SpyBufferI32, SpyBufferI64, SpyBufferU64, SpyBufferU8,
};

#[derive(Clone, Debug)]
pub enum SpyArrayInner {
    I64(Arc<Vec<i64>>),
    U64(Arc<Vec<u64>>),
    I32(Arc<Vec<i32>>),
    F32(Arc<Vec<f32>>),
    F64(Arc<Vec<f64>>),
    U8(Arc<Vec<u8>>),
}

impl SpyBufferElem for i64 {
    const PEP3118_FMT: &'static CStr = c"q";
    const ARROW_FMT: &'static CStr = c"l";
    const TYPESTR: &'static str = END_I64;
    fn wrap_arc(data: Arc<Vec<Self>>) -> SpyArrayInner { SpyArrayInner::I64(data) }
}
impl SpyBufferElem for u64 {
    const PEP3118_FMT: &'static CStr = c"Q";
    const ARROW_FMT: &'static CStr = c"L";
    const TYPESTR: &'static str = END_U64;
    fn wrap_arc(data: Arc<Vec<Self>>) -> SpyArrayInner { SpyArrayInner::U64(data) }
}
impl SpyBufferElem for i32 {
    const PEP3118_FMT: &'static CStr = c"i";
    const ARROW_FMT: &'static CStr = c"i";
    const TYPESTR: &'static str = END_I32;
    fn wrap_arc(data: Arc<Vec<Self>>) -> SpyArrayInner { SpyArrayInner::I32(data) }
}
impl SpyBufferElem for f32 {
    const PEP3118_FMT: &'static CStr = c"f";
    const ARROW_FMT: &'static CStr = c"f";
    const TYPESTR: &'static str = END_F32;
    fn wrap_arc(data: Arc<Vec<Self>>) -> SpyArrayInner { SpyArrayInner::F32(data) }
}
impl SpyBufferElem for f64 {
    const PEP3118_FMT: &'static CStr = c"d";
    const ARROW_FMT: &'static CStr = c"g";
    const TYPESTR: &'static str = END_F64;
    fn wrap_arc(data: Arc<Vec<Self>>) -> SpyArrayInner { SpyArrayInner::F64(data) }
}
impl SpyBufferElem for u8 {
    const PEP3118_FMT: &'static CStr = c"B";
    const ARROW_FMT: &'static CStr = c"C";
    const TYPESTR: &'static str = "|u1";
    fn wrap_arc(data: Arc<Vec<Self>>) -> SpyArrayInner { SpyArrayInner::U8(data) }
}

/// Zero-copy numeric array handle bridging Rust `Vec<T>` directly into Python,
/// NumPy, Pandas, and Polars without element boxing or memory copying.
#[derive(Clone, Debug)]
pub struct SpyArray {
    inner: SpyArrayInner,
}

impl SpyArray {
    /// Wraps an owned `Vec<T>` with **zero copies** (`O(1)`).
    #[inline]
    pub fn from_vec<T: SpyBufferElem>(vec: Vec<T>) -> Self {
        Self {
            inner: T::wrap_arc(Arc::new(vec)),
        }
    }

    /// Copies a borrowed slice once into a shared zero-copy buffer.
    #[inline]
    pub fn from_slice<T: SpyBufferElem>(slice: &[T]) -> Self {
        Self::from_vec(slice.to_vec())
    }

    /// Returns the number of elements in this buffer.
    #[inline]
    pub fn len(&self) -> usize {
        match &self.inner {
            SpyArrayInner::I64(v) => v.len(),
            SpyArrayInner::U64(v) => v.len(),
            SpyArrayInner::I32(v) => v.len(),
            SpyArrayInner::F32(v) => v.len(),
            SpyArrayInner::F64(v) => v.len(),
            SpyArrayInner::U8(v) => v.len(),
        }
    }

    /// Returns `true` when the buffer contains zero elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn to_py_holder<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        match &self.inner {
            SpyArrayInner::I64(v) => Ok(Bound::new(py, SpyBufferI64::new(Arc::clone(v)))?.into_any()),
            SpyArrayInner::U64(v) => Ok(Bound::new(py, SpyBufferU64::new(Arc::clone(v)))?.into_any()),
            SpyArrayInner::I32(v) => Ok(Bound::new(py, SpyBufferI32::new(Arc::clone(v)))?.into_any()),
            SpyArrayInner::F32(v) => Ok(Bound::new(py, SpyBufferF32::new(Arc::clone(v)))?.into_any()),
            SpyArrayInner::F64(v) => Ok(Bound::new(py, SpyBufferF64::new(Arc::clone(v)))?.into_any()),
            SpyArrayInner::U8(v) => Ok(Bound::new(py, SpyBufferU8::new(Arc::clone(v)))?.into_any()),
        }
    }
}

/// Concise, Pythonic helper: wraps a Rust `Vec<T>` as a zero-copy [`SpyArray`] for direct
/// use inside `pd.DataFrame(...)`, `pl.DataFrame(...)`, `np.asarray(...)`, or `memoryview`.
///
/// ```ignore
/// let df = pd.DataFrame({
///     "id": buf(ids),
///     "score": buf(scores),
/// });
/// ```
#[inline]
pub fn buf<T: SpyBufferElem>(vec: Vec<T>) -> SpyArray {
    SpyArray::from_vec(vec)
}

/// Copies a borrowed slice `&[T]` into a [`SpyArray`] via a single contiguous `memcpy`.
#[inline]
pub fn buf_slice<T: SpyBufferElem>(slice: &[T]) -> SpyArray {
    SpyArray::from_slice(slice)
}

impl<T: SpyBufferElem> From<Vec<T>> for SpyArray {
    #[inline]
    fn from(vec: Vec<T>) -> Self {
        Self::from_vec(vec)
    }
}

static NUMPY_ASARRAY: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

#[inline]
fn loaded_module<'py>(py: Python<'py>, name: &CStr) -> Option<*mut ffi::PyObject> {
    // SAFETY: `PyImport_GetModuleDict` returns a borrowed reference to `sys.modules` while GIL is held.
    let modules = unsafe { ffi::PyImport_GetModuleDict() };
    if modules.is_null() {
        return None;
    }
    let _ = py;
    let found = unsafe { ffi::PyDict_GetItemString(modules, name.as_ptr()) };
    if found.is_null() { None } else { Some(found) }
}

fn export_spy_array<'py>(py: Python<'py>, arr: &SpyArray) -> PyResult<Bound<'py, PyAny>> {
    let holder = arr.to_py_holder(py)?;

    // Fast path 1: if NumPy is already loaded (true for both NumPy & Pandas), return a zero-copy
    // `numpy.ndarray` view via `__array_interface__` / PEP 3118 (avoids importing NumPy otherwise).
    if let Some(np_ptr) = loaded_module(py, c"numpy") {
        let asarray = NUMPY_ASARRAY.get_or_try_init(py, || {
            // SAFETY: `np_ptr` is a valid borrowed pointer from `sys.modules`.
            let f = unsafe { ffi::PyObject_GetAttrString(np_ptr, c"asarray".as_ptr()) };
            if f.is_null() {
                Err(PyErr::fetch(py))
            } else {
                Ok(unsafe { Bound::from_owned_ptr(py, f).unbind() })
            }
        })?;
        // SAFETY: single-arg PEP 590 vectorcall with no tuple allocation.
        let arg_ptr = holder.as_ptr();
        let res = unsafe {
            ffi::PyObject_Vectorcall(asarray.as_ptr(), &arg_ptr, 1, ptr::null_mut())
        };
        if res.is_null() {
            return Err(PyErr::fetch(py));
        }
        return Ok(unsafe { Bound::from_owned_ptr(py, res) });
    }

    // Fast path 2: if Polars (or PyArrow) is already loaded without NumPy, return the `SpyBuffer*`
    // directly so Polars consumes `__arrow_c_array__` with zero copies (~8 us for 250k rows).
    if loaded_module(py, c"polars").is_some() || loaded_module(py, c"pyarrow").is_some() {
        return Ok(holder);
    }

    // Default: wrap in a standard CPython typed `memoryview` (zero copy, works with stdlib & C-exts).
    // SAFETY: `holder` implements PEP 3118 `__getbuffer__`.
    let mv = unsafe { ffi::PyMemoryView_FromObject(holder.as_ptr()) };
    if mv.is_null() {
        return Err(PyErr::fetch(py));
    }
    Ok(unsafe { Bound::from_owned_ptr(py, mv) })
}

impl SpyToPy for SpyArray {
    #[inline]
    fn to_spy_py<'py>(&self, py: Python<'py>) -> SpyResult<Bound<'py, PyAny>> {
        export_spy_array(py, self).map_err(|err| RuntimeError::from_py_err(py, err))
    }
}

impl<'py> IntoPyObject<'py> for SpyArray {
    type Target = PyAny;
    type Output = Bound<'py, PyAny>;
    type Error = PyErr;

    #[inline]
    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {
        export_spy_array(py, &self)
    }
}

impl<'py> IntoPyObject<'py> for &SpyArray {
    type Target = PyAny;
    type Output = Bound<'py, PyAny>;
    type Error = PyErr;

    #[inline]
    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {
        export_spy_array(py, self)
    }
}

/// Fast C-contiguous PEP 3118 bulk extraction (`PyBuffer<T>`) for reading NumPy arrays,
/// `memoryview`, `array.array`, `bytes`, or Pandas/Polars Series (via `.to_numpy()`)
/// straight into `Vec<T>` via `memcpy` instead of per-element `.tolist()` unboxing.
#[inline]
pub fn try_extract_vec_buffer<T: Element + Copy + Default>(obj: &Bound<'_, PyAny>) -> Option<Vec<T>> {
    if let Ok(pb) = PyBuffer::<T>::get(obj)
        && pb.is_c_contiguous()
    {
        let mut out = vec![T::default(); pb.item_count()];
        if pb.copy_to_slice(obj.py(), &mut out).is_ok() {
            return Some(out);
        }
    }
    // Check `.to_numpy()` for Pandas Series / Index / Polars Series when available.
    // SAFETY: fast C-API attribute probe avoids allocating a Python string when absent.
    let to_np = unsafe { ffi::PyObject_GetAttrString(obj.as_ptr(), c"to_numpy".as_ptr()) };
    if to_np.is_null() {
        unsafe { ffi::PyErr_Clear() };
        return None;
    }
    let arr_ptr = unsafe {
        let res = ffi::PyObject_CallNoArgs(to_np);
        ffi::Py_DECREF(to_np);
        res
    };
    if arr_ptr.is_null() {
        unsafe { ffi::PyErr_Clear() };
        return None;
    }
    let arr = unsafe { Bound::from_owned_ptr(obj.py(), arr_ptr) };
    if let Ok(pb) = PyBuffer::<T>::get(&arr)
        && pb.is_c_contiguous()
    {
        let mut out = vec![T::default(); pb.item_count()];
        if pb.copy_to_slice(obj.py(), &mut out).is_ok() {
            return Some(out);
        }
    }
    None
}

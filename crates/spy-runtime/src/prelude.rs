//! Ergonomic, Python-friendly prelude for SPY programs.
//!
//! ```ignore
//! use python::pandas as pd;
//! use spy_runtime::prelude::*;
//!
//! let (ids, scores) = ...;
//! let df = pd.DataFrame({ "id": buf(ids), "score": buf(scores) });
//! ```

#[cfg(feature = "embedded")]
pub use crate::buffer::{buf, buf_slice, SpyArray, SpyBufferElem};
pub use crate::parallel::{num_threads, par_chunks, par_fill, par_map, par_map3, par_reduce};
#[cfg(feature = "embedded")]
pub use crate::runtime::{
    GilGuard, SpyBinOp, SpyBytes, SpyCallable, SpyModule, SpyObject, SpyResult, SpyResultExt,
    SpyRuntime, SpySession,
};
#[cfg(feature = "embedded")]
pub use crate::{impl_spy_record, py_dict, py_list, py_tuple};

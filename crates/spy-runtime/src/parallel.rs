//! Zero-dependency multi-core parallel helpers powered by `std::thread::scope`.
//!
//! Designed to pair with [`crate::buf`] so CPU-heavy custom Rust loops run across all CPU
//! cores (with zero locking and zero extra Cargo dependencies) before handing contiguous
//! output vectors zero-copy into Pandas, NumPy, or Polars.

use std::num::NonZeroUsize;
use std::thread;

/// Minimum element count below which parallel helpers run inline on the calling thread
/// to avoid thread-spawn overhead on small datasets.
const PAR_THRESHOLD: usize = 8_192;

/// Returns the number of worker threads SPY will use for parallel helpers.
#[inline]
pub fn num_threads() -> usize {
    thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(1)
}

/// Runs `f(start, end)` across disjoint contiguous index ranges partitioning `0..n`.
pub fn par_chunks<F>(n: usize, f: F)
where
    F: Fn(usize, usize) + Sync,
{
    let threads = num_threads();
    if n < PAR_THRESHOLD || threads <= 1 {
        f(0, n);
        return;
    }
    let chunk = n.div_ceil(threads);
    let f_ref = &f;
    thread::scope(|s| {
        let mut start = 0;
        while start < n {
            let end = (start + chunk).min(n);
            s.spawn(move || f_ref(start, end));
            start = end;
        }
    });
}

/// Fills `out[i] = f(i)` across all CPU cores without locking.
pub fn par_fill<T, F>(out: &mut [T], f: F)
where
    T: Send,
    F: Fn(usize) -> T + Sync,
{
    let n = out.len();
    let threads = num_threads();
    if n < PAR_THRESHOLD || threads <= 1 {
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = f(i);
        }
        return;
    }
    let chunk = n.div_ceil(threads);
    let f_ref = &f;
    thread::scope(|s| {
        for (c_idx, slice) in out.chunks_mut(chunk).enumerate() {
            let base = c_idx * chunk;
            s.spawn(move || {
                for (offset, slot) in slice.iter_mut().enumerate() {
                    *slot = f_ref(base + offset);
                }
            });
        }
    });
}

/// Computes `Vec<T>` of length `n` in parallel where element `i` is `f(i)`.
///
/// Uses `spare_capacity_mut` so worker threads write directly into uninitialized memory
/// (avoiding a single-threaded zero-fill pass before computing).
pub fn par_map<T, F>(n: usize, f: F) -> Vec<T>
where
    T: Copy + Send,
    F: Fn(usize) -> T + Sync,
{
    let mut out = Vec::<T>::with_capacity(n);
    let spare = out.spare_capacity_mut();
    let threads = num_threads();
    if n < PAR_THRESHOLD || threads <= 1 {
        for (i, slot) in spare.iter_mut().enumerate() {
            slot.write(f(i));
        }
    } else {
        let chunk = n.div_ceil(threads);
        let f_ref = &f;
        thread::scope(|s| {
            for (c_idx, slice) in spare.chunks_mut(chunk).enumerate() {
                let base = c_idx * chunk;
                s.spawn(move || {
                    for (offset, slot) in slice.iter_mut().enumerate() {
                        slot.write(f_ref(base + offset));
                    }
                });
            }
        });
    }
    // SAFETY: every element in `0..n` was initialized above (and `thread::scope` propagates panics).
    unsafe { out.set_len(n) };
    out
}

/// Computes 3 contiguous column vectors `(Vec<A>, Vec<B>, Vec<C>)` of length `n` in parallel
/// (structure-of-arrays layout) without double-writing/zero-filling, ideal for feeding
/// `pd.DataFrame` / `pl.DataFrame` via [`crate::buf`].
pub fn par_map3<A, B, C, F>(n: usize, f: F) -> (Vec<A>, Vec<B>, Vec<C>)
where
    A: Copy + Send,
    B: Copy + Send,
    C: Copy + Send,
    F: Fn(usize) -> (A, B, C) + Sync,
{
    let mut out_a = Vec::<A>::with_capacity(n);
    let mut out_b = Vec::<B>::with_capacity(n);
    let mut out_c = Vec::<C>::with_capacity(n);

    let sp_a = out_a.spare_capacity_mut();
    let sp_b = out_b.spare_capacity_mut();
    let sp_c = out_c.spare_capacity_mut();

    let threads = num_threads();
    if n < PAR_THRESHOLD || threads <= 1 {
        for i in 0..n {
            let (a, b, c) = f(i);
            sp_a[i].write(a);
            sp_b[i].write(b);
            sp_c[i].write(c);
        }
    } else {
        let chunk = n.div_ceil(threads);
        let f_ref = &f;
        thread::scope(|s| {
            for (c_idx, ((sa, sb), sc)) in sp_a
                .chunks_mut(chunk)
                .zip(sp_b.chunks_mut(chunk))
                .zip(sp_c.chunks_mut(chunk))
                .enumerate()
            {
                let base = c_idx * chunk;
                s.spawn(move || {
                    for offset in 0..sa.len() {
                        let (a, b, c) = f_ref(base + offset);
                        sa[offset].write(a);
                        sb[offset].write(b);
                        sc[offset].write(c);
                    }
                });
            }
        });
    }
    // SAFETY: every slot in `0..n` was written before returning (panics abort via `thread::scope`).
    unsafe {
        out_a.set_len(n);
        out_b.set_len(n);
        out_c.set_len(n);
    }
    (out_a, out_b, out_c)
}

/// Parallel map-reduce over `0..n` using one independent accumulator per CPU core.
pub fn par_reduce<Acc, Init, Fold, Combine>(n: usize, init: Init, fold: Fold, combine: Combine) -> Acc
where
    Acc: Send,
    Init: Fn() -> Acc + Sync,
    Fold: Fn(&mut Acc, usize) + Sync,
    Combine: Fn(Acc, Acc) -> Acc,
{
    let threads = num_threads();
    if n < PAR_THRESHOLD || threads <= 1 {
        let mut acc = init();
        for i in 0..n {
            fold(&mut acc, i);
        }
        return acc;
    }

    let chunk = n.div_ceil(threads);
    let init_ref = &init;
    let fold_ref = &fold;
    thread::scope(|s| {
        let mut handles = Vec::with_capacity(threads);
        let mut start = 0;
        while start < n {
            let end = (start + chunk).min(n);
            handles.push(s.spawn(move || {
                let mut local = init_ref();
                for i in start..end {
                    fold_ref(&mut local, i);
                }
                local
            }));
            start = end;
        }
        let mut total = init();
        for h in handles {
            total = combine(total, h.join().expect("SPY parallel worker panicked"));
        }
        total
    })
}

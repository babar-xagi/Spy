# 📊 SPY vs CPython 3.15 — Benchmark Report (Phases 0–4)

Comprehensive performance, memory, startup, parser, and build-time comparison between **CPython 3.15.2** 🐍 and **SPY (Super Python, Phases 0–4)** 🦀 measured directly on the host environment.

---

## 🖥️ 1. Test Environment & Methodology

| Property | Value |
| --- | --- |
| **OS / Kernel** | Linux `6.18.58.1-microsoft-standard-WSL2` (`x86_64`, Ubuntu WSL2, glibc `2.43`) |
| **CPU** | Intel Core `i5-10210U` @ `1.60GHz` (8 logical cores) |
| **Rust Toolchain** | `rustc 1.100.1` (`20ddd0171`), `pyo3 0.30.1` |
| **Python Runtime** | `Python 3.15.2` (`/home/xagi/.local/bin/python3.15`, shared `libpython3.15.so`) |
| **SPY Build Profile** | Release (`--release` via `target/release/spy`) |
| **Measurement Harness** | [run_benchmarks.py](run_benchmarks.py) using monotonic `time.perf_counter_ns()` and Linux `os.wait4` (`ru_maxrss` Peak RSS) |

- ✅ Every CPython vs SPY runtime case verifies identical `stdout` checksums/JSON output across all runs.
- 🔥 Warmup iterations precede measured iterations in every runtime benchmark.
- 🏗️ Build metrics cover pure-Rust (`rustc`), Python-enabled (`cargo` + `spy-runtime` + `pyo3`) cold/warm compilation paths, and Phase 4 mixed AST parsing (`spy ast`).

---

## 📋 2. Executive Summary

| Benchmark | SPY (Median) | CPython 3.15 (Median) | Speedup vs CPython | Peak RSS (SPY / CPython) |
| --- | ---: | ---: | ---: | ---: |
| ⚡ **Startup (pure Rust)** | `2.29 ms` | `21.17 ms` | **9.26x faster** | `13.57 MiB` / `13.57 MiB` |
| 🐍 **Startup (embedded CPython)** | `19.62 ms` | `21.17 ms` | **1.08x faster** | `15.96 MiB` / `13.57 MiB` |
| 🧮 **Prime Count (`< 150,000`)** | `29.50 ms` | `149.74 ms` | **5.08x faster** | `15.96 MiB` / `13.58 MiB` |
| 🚀 **Mixed: 200k Collatz + `json.dumps`** | `64.65 ms` | `1,645.70 ms` | **25.46x faster** | `18.84 MiB` / `14.34 MiB` |
| 🧩 **10k Nested Dicts (`SpyRuntime::session`)** | `26.39 ms` | `36.31 ms` | **1.38x faster** | `19.16 MiB` / `14.48 MiB` |
| 🧩 **10k Nested Dicts (`SpyObject` chained)** | `29.23 ms` | `36.31 ms` | **1.24x faster** | `19.28 MiB` / `14.48 MiB` |
| 🔗 **100k `math.sqrt` (`with_gil` batched)** | `26.24 ms` | `27.43 ms` | **1.05x faster** | `16.07 MiB` / `13.58 MiB` |
| ⚡ **100k `math.sqrt` (`SpyCallable` bound)** | `31.87 ms` | `27.43 ms` | **0.86x** | `16.02 MiB` / `13.58 MiB` |
| 📦 **100k `math.sqrt` (`LazyPyModule PyOnceLock`)** | `44.57 ms` | `27.43 ms` | **0.62x** | `16.06 MiB` / `13.58 MiB` |
| 🔍 **Phase 4 Parser (`spy ast mixed_syntax.rs`)** | `2.91 ms` | — | **Zero-copy AST parse** | `13.59 MiB` |

---

## ⚡ 3. Execution Speed Benchmarks

### 3.1 Compute & Mixed Rust/Python Workloads

- **Prime Count (`< 150,000`)**: [cases/compute_loop.rs](cases/compute_loop.rs) vs [cases/compute_loop.py](cases/compute_loop.py) — trial division counting `13848` primes.
- **Mixed Collatz + `json.dumps` (`200,000`)**: [cases/mixed_workload.rs](cases/mixed_workload.rs) vs [cases/mixed_workload.py](cases/mixed_workload.py) — computes `22,938,602` total steps across `1..=200,000` (max `382`), then serializes via Python's `json.dumps(..., sort_keys=True)`.

```mermaid
xychart-beta
    title "Compute and Mixed Workloads - Median Time in ms (Lower is Better)"
    x-axis ["Primes SPY", "Primes CPython", "Mixed SPY", "Mixed CPython"]
    y-axis "Median Wall Time (ms)" 0 --> 1700
    bar [29.50, 149.74, 64.65, 1645.70]
```

```text
Prime Count (< 150k) — lower is better:
  SPY (native Rust)   | ██████░░░░░░░░░░░░░░░░░░░░░░░░░░   29.50 ms  (5.08x faster)
  CPython 3.15        | ████████████████████████████████  149.74 ms

Mixed Workload (200k Collatz + Python json.dumps) — lower is better:
  SPY (Rust + json)   | █░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░   64.65 ms  (25.46x faster)
  CPython 3.15        | ████████████████████████████████ 1645.70 ms
```

| Case | Runs | Min (ms) | Median (ms) | Mean (ms) | Max (ms) | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 🦀 **SPY — Prime Count (`< 150k`)** | 7 | `27.76` | `29.50` | `29.99` | `32.61` | `16,340 KiB` (`15.96 MiB`) |
| 🐍 **CPython 3.15 — Prime Count (`< 150k`)** | 5 | `147.80` | `149.74` | `151.56` | `158.91` | `13,904 KiB` (`13.58 MiB`) |
| 🚀 **SPY — Mixed Collatz (`200k`) + `json.dumps`** | 7 | `62.64` | `64.65` | `65.14` | `68.67` | `19,296 KiB` (`18.84 MiB`) |
| 🐍 **CPython 3.15 — Mixed Collatz (`200k`) + `json.dumps`** | 5 | `1,586.99` | `1,645.70` | `1,654.18` | `1,717.67` | `14,688 KiB` (`14.34 MiB`) |

---

### 3.2 FFI Bridge (`100k × math.sqrt`) & Phase 3 Object System (`10k` Nested Dicts)

- **Bridge Calls**: [cases/python_calls.rs](cases/python_calls.rs) (`per-call` lock-free `PyOnceLock`, `callable` pre-bound `SpyCallable`, and `batched` `SpyRuntime::try_with_gil`) vs [cases/python_calls.py](cases/python_calls.py).
- **Object System**: [cases/object_system.rs](cases/object_system.rs) (`SpyObject` + `py_dict!` + `SpyResultExt` fluent chaining vs `SpyRuntime::session`) vs [cases/object_system.py](cases/object_system.py) — builds 10,000 nested `{"val": i * 3}` dictionaries and sums all lookups (`total=149985000`).

```mermaid
xychart-beta
    title "100k Python Calls and 10k Nested Dicts - Median Time in ms (Lower is Better)"
    x-axis ["100k Batched", "100k CPy", "100k Callable", "100k OnceLock", "10k Session", "10k SpyObj", "10k CPy"]
    y-axis "Median Wall Time (ms)" 0 --> 50
    bar [26.24, 27.43, 31.87, 44.57, 26.39, 29.23, 36.31]
```

```text
100,000 × math.sqrt() Calls (5 runs) — lower is better:
  SPY (with_gil batched)        | ███████████████████░░░░░░░░░░░░░  26.24 ms  (1.05x vs CPython)
  CPython 3.15 (local sqrt)     | ████████████████████░░░░░░░░░░░░  27.43 ms
  SPY (SpyCallable bound)       | ███████████████████████░░░░░░░░░  31.87 ms  (no getattr per call)
  SPY (LazyPyModule PyOnceLock) | ████████████████████████████████  44.57 ms  (down from 60.19 ms in Phase 2)

10,000 Nested Dicts Create + Lookup (5 runs) — lower is better:
  SPY (SpyRuntime::session)     | ███████████████████████░░░░░░░░░  26.39 ms  (1.38x faster)
  SPY (SpyObject chained)       | ██████████████████████████░░░░░░  29.23 ms  (1.24x faster)
  CPython 3.15                  | ████████████████████████████████  36.31 ms
```

| Case | Runs | Min (ms) | Median (ms) | Mean (ms) | Max (ms) | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| ⚡ **SPY — Pure Rust Startup** | 15 | `2.14` | `2.29` | `2.35` | `2.80` | `13,896 KiB` (`13.57 MiB`) |
| 🐍 **SPY — Embedded CPython Startup** | 15 | `18.26` | `19.62` | `19.91` | `23.19` | `16,344 KiB` (`15.96 MiB`) |
| 🐍 **CPython 3.15 Startup** | 15 | `18.97` | `21.17` | `21.08` | `23.09` | `13,900 KiB` (`13.57 MiB`) |
| 🔗 **SPY — 100k `math.sqrt` (`with_gil` batched)** | 5 | `25.43` | `26.24` | `26.24` | `26.91` | `16,456 KiB` (`16.07 MiB`) |
| 🐍 **CPython 3.15 — 100k `math.sqrt` (local)** | 5 | `26.52` | `27.43` | `27.60` | `28.79` | `13,908 KiB` (`13.58 MiB`) |
| ⚡ **SPY — 100k `math.sqrt` (`SpyCallable`)** | 5 | `31.22` | `31.87` | `32.06` | `33.24` | `16,404 KiB` (`16.02 MiB`) |
| 📦 **SPY — 100k `math.sqrt` (`PyOnceLock`)** | 5 | `44.29` | `44.57` | `44.93` | `46.87` | `16,444 KiB` (`16.06 MiB`) |
| 🧩 **SPY — 10k Dicts (`SpyRuntime::session`)** | 5 | `26.36` | `26.39` | `26.58` | `26.95` | `19,616 KiB` (`19.16 MiB`) |
| 🧩 **SPY — 10k Dicts (`SpyObject` chained)** | 5 | `28.92` | `29.23` | `29.50` | `30.83` | `19,744 KiB` (`19.28 MiB`) |
| 🐍 **CPython 3.15 — 10k Dicts** | 5 | `30.33` | `36.31` | `37.11` | `47.86` | `14,828 KiB` (`14.48 MiB`) |
| 🔍 **SPY — Phase 4 Parser (`spy ast mixed_syntax.rs`)** | 15 | `2.54` | `2.91` | `3.10` | `4.20` | `13,912 KiB` (`13.59 MiB`) |

---

## 🧠 4. Memory Footprint (Peak RSS)

```mermaid
xychart-beta
    title "Runtime Peak Memory Footprint - Max RSS in MiB (Lower is Better)"
    x-axis ["Start Pure", "Start CPy", "Start SPY-Py", "10k Dicts CPy", "10k Dicts SPY", "Mixed CPy", "Mixed SPY"]
    y-axis "Peak RSS (MiB)" 0 --> 22
    bar [13.57, 13.57, 15.96, 14.48, 19.28, 14.34, 18.84]
```

- Embedding CPython inside a SPY binary adds `~2.4–4.8 MiB` RSS over standalone `python3.15` (`15.96–19.28 MiB` vs `13.57–14.48 MiB`) due to mapping both the native Rust/PyO3 executable and `libpython3.15.so`.

---

## 🏗️ 5. Build Speed & Output Binary Size

```mermaid
xychart-beta
    title "SPY Build, Check, and Parse Latency in ms (Lower is Better)"
    x-axis ["AST Parse", "Check Pure", "Build Pure", "Check Py Warm", "Build Py Dbg", "Build Py Rel", "Build Py Cold"]
    y-axis "Wall Time (ms)" 0 --> 12500
    bar [2.91, 73.1, 147.2, 204.9, 359.7, 456.3, 12251.2]
```

| Build / Frontend Step | Wall Time | Peak Build RSS | Output Binary Size |
| --- | ---: | ---: | ---: |
| 🔍 `spy ast examples/mixed_syntax.rs` (Phase 4 parser) | `2.9 ms` | `13,912 KiB` (`13.59 MiB`) | — |
| 🔍 `spy check` (pure Rust, `rustc`) | `73.1 ms` | `70,184 KiB` (`68.5 MiB`) | — |
| 🛠️ `spy build` debug (pure Rust, `rustc`) | `140.2 ms` | `87,468 KiB` (`85.4 MiB`) | `4,493,208 B` (`4.28 MiB`) |
| 📦 `spy build --release` (pure Rust, `rustc`) | `147.2 ms` | `88,556 KiB` (`86.5 MiB`) | `4,492,368 B` (`4.28 MiB`) |
| ❄️ `spy build --release` (Python, **cold cache**) | `12,251.2 ms` (`12.25 s`) | `408,084 KiB` (`398.5 MiB`) | `622,072 B` (`607.5 KiB`) |
| 🔍 `spy check` (Python, **warm cache**) | `204.9 ms` | `99,188 KiB` (`96.9 MiB`) | — |
| 🔥 `spy build` debug (Python, **warm cache**) | `359.7 ms` | `133,496 KiB` (`130.4 MiB`) | `10,188,560 B` (`9.72 MiB`) |
| 🚀 `spy build --release` (Python, **warm cache**) | `456.3 ms` | `133,764 KiB` (`130.6 MiB`) | `622,072 B` (`607.5 KiB`) |

---

## 🎯 6. Key Findings (Phase 2 → Phases 3–4 Improvements)

1. ⚡ **Lock-free `PyOnceLock` + `SpyCallable` slashed bridge latency**: Per-call `LazyPyModule::call` dropped from `60.19 ms` (Phase 2 mutex lookup) to `44.57 ms`, pre-bound `SpyCallable` runs in `31.87 ms`, and batched `SpyRuntime::try_with_gil` (`26.24 ms`) slightly beats CPython 3.15's local `sqrt` loop (`27.43 ms`).
2. 🧩 **Phase 3 object system beats CPython on 10k nested dicts**: Both `SpyRuntime::session` (`26.39 ms`, **1.38x**) and fluent `SpyObject` + `py_dict!` (`29.23 ms`, **1.24x**) beat CPython 3.15 (`36.31 ms`).
3. 🔍 **Zero-copy Phase 4 parser runs in `< 3 ms`**: Parsing [examples/mixed_syntax.rs](../examples/mixed_syntax.rs) into a full mixed Rust/Python AST (imports, functions, dicts, lists, slices, kwargs, and scope bindings) completes end-to-end via `spy ast` in `2.91 ms`.
4. 🛠️ **Fast-path Python discovery accelerated warm checks**: Warm `spy check` on Python-enabled `.rs` files completes in `204.9 ms`, and warm `spy build --release` produces a `607.5 KiB` executable in `456.3 ms`.

---

## 🧪 7. Reproducing These Benchmarks

```bash
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
python3.15 benchmark/run_benchmarks.py
```

Raw measurements are written to [results.json](results.json).

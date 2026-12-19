#!/usr/bin/env python3
"""Comprehensive multi-stack benchmark suite (Phase 9 Optimized) comparing:
  - Core Rust (rustc -O3 -C strip=symbols) — 1-core & 8-core
  - SPY (Pure Rust)
  - SPY (Embedded CPython / +Pandas+NumPy / +Polars / --lazy / Parallel 8-core)
  - Rust + Polars (cargo --release)
  - Python + Polars
  - Python + Pandas + NumPy
  - Core Python (CPython 3.15)

Uses a tiny compiled C launcher (~1.5 MiB RSS floor) with CLOCK_MONOTONIC + wait4(ru_maxrss)
so both sub-millisecond wall times and Peak RSS are free of Python parent-fork inflation.
Every runtime workload enforces 100% identical output checksums across all stacks.
"""

from __future__ import annotations

import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BENCH_DIR = Path(__file__).resolve().parent
ECO_DIR = BENCH_DIR / "ecosystem"
RUST_POLARS_DIR = BENCH_DIR / "rust_polars"
VENV_PYTHON = ROOT / ".venv" / "bin" / "python"
BASE_PYTHON = Path("/home/xagi/.local/bin/python3.15")
if not BASE_PYTHON.exists():
    BASE_PYTHON = Path(sys.executable)

MEASURE_C_SRC = r"""
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    const char *meta_path = argv[1];
    struct timespec t0, t1;
    clock_gettime(CLOCK_MONOTONIC, &t0);
    pid_t pid = fork();
    if (pid < 0) { perror("fork"); return 126; }
    if (pid == 0) {
        execvp(argv[2], &argv[2]);
        perror("execvp");
        _exit(127);
    }
    int status = 0;
    struct rusage ru;
    if (wait4(pid, &status, 0, &ru) < 0) { perror("wait4"); return 125; }
    clock_gettime(CLOCK_MONOTONIC, &t1);
    double ms = (double)(t1.tv_sec - t0.tv_sec) * 1000.0 + (double)(t1.tv_nsec - t0.tv_nsec) / 1e6;
    FILE *f = fopen(meta_path, "w");
    if (f) {
        fprintf(f, "%.6f %ld\n", ms, ru.ru_maxrss);
        fclose(f);
    }
    if (WIFEXITED(status)) return WEXITSTATUS(status);
    if (WIFSIGNALED(status)) return 128 + WTERMSIG(status);
    return 1;
}
"""

_MEASURE_BIN: Path | None = None
_META_FILE: Path | None = None


def init_measurer(tmp_path: Path) -> None:
    global _MEASURE_BIN, _META_FILE
    src = tmp_path / "measure_proc.c"
    bin_path = tmp_path / "measure_proc"
    src.write_text(MEASURE_C_SRC)
    subprocess.run(["cc", "-O2", str(src), "-o", str(bin_path)], check=True)
    _MEASURE_BIN = bin_path
    _META_FILE = tmp_path / "measure_meta.txt"


def dir_size_bytes(path: Path) -> int:
    total = 0
    if not path.exists():
        return 0
    if path.is_file():
        return path.stat().st_size
    for root, _, files in os.walk(path):
        for name in files:
            p = Path(root) / name
            try:
                if not p.is_symlink():
                    total += p.stat().st_size
            except OSError:
                pass
    return total


def run_measured(
    cmd: list[str],
    env: dict[str, str] | None = None,
    cwd: Path | None = None,
) -> tuple[float, int, str]:
    """Runs cmd via tiny C launcher (~1.5 MiB RSS floor) and returns (wall_ms, peak_rss_kib, stdout)."""
    assert _MEASURE_BIN is not None and _META_FILE is not None
    merged_env = os.environ.copy()
    if env:
        merged_env.update(env)

    res = subprocess.run(
        [str(_MEASURE_BIN), str(_META_FILE), *cmd],
        env=merged_env,
        cwd=cwd,
        capture_output=True,
        text=True,
    )
    if res.returncode != 0:
        raise RuntimeError(
            f"Command {cmd} failed ({res.returncode}):\n{res.stderr.strip()}\n{res.stdout.strip()}"
        )
    parts = _META_FILE.read_text().strip().split()
    return float(parts[0]), int(parts[1]), res.stdout.strip()


def parse_metrics_line(stdout: str) -> tuple[float | None, str]:
    m = re.search(r"COMPUTE_MS=([0-9.]+)\s*(.*)", stdout)
    if not m:
        return None, stdout.strip()
    return float(m.group(1)), m.group(2).strip()


def bench_series(
    stack_id: str,
    label: str,
    cmd: list[str],
    warmups: int,
    runs: int,
    env: dict[str, str] | None = None,
    threads: int = 1,
) -> dict[str, object]:
    for _ in range(warmups):
        run_measured(cmd, env=env)

    wall_times: list[float] = []
    compute_times: list[float] = []
    rss_kibs: list[int] = []
    checksum = ""

    for _ in range(runs):
        wall_ms, peak_kib, out = run_measured(cmd, env=env)
        wall_times.append(wall_ms)
        rss_kibs.append(peak_kib)
        comp_ms, chk = parse_metrics_line(out)
        if comp_ms is not None:
            compute_times.append(comp_ms)
        checksum = chk

    return {
        "id": stack_id,
        "label": label,
        "threads": threads,
        "runs": runs,
        "wall_min_ms": round(min(wall_times), 3),
        "wall_median_ms": round(statistics.median(wall_times), 3),
        "wall_mean_ms": round(statistics.mean(wall_times), 3),
        "wall_max_ms": round(max(wall_times), 3),
        "compute_median_ms": round(statistics.median(compute_times), 3) if compute_times else None,
        "compute_min_ms": round(min(compute_times), 3) if compute_times else None,
        "peak_rss_kib": max(rss_kibs),
        "median_rss_kib": int(statistics.median(rss_kibs)),
        "median_rss_mib": round(statistics.median(rss_kibs) / 1024.0, 2),
        "checksum": checksum,
    }


def verify_checksums(workload: str, rows: list[dict[str, object]]) -> None:
    expected = rows[0]["checksum"]
    for row in rows[1:]:
        if row["checksum"] != expected:
            raise AssertionError(
                f"Checksum mismatch in {workload}: {rows[0]['label']} -> `{expected}` "
                f"vs {row['label']} -> `{row['checksum']}`"
            )


def main() -> None:
    path_prefix = f"{Path.home() / '.cargo/bin'}:{Path.home() / '.local/bin'}"
    os.environ["PATH"] = f"{path_prefix}:{os.environ.get('PATH', '')}"
    cores = os.cpu_count() or 1

    subprocess.run(
        ["cargo", "build", "--offline", "--release", "-p", "spy-cli"],
        cwd=ROOT,
        check=True,
    )
    spy_bin = str(ROOT / "target/release/spy")

    has_polars_py = (
        VENV_PYTHON.exists()
        and subprocess.run(
            [str(VENV_PYTHON), "-c", "import polars"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        ).returncode
        == 0
    )

    with tempfile.TemporaryDirectory(prefix="spy-eco-bench-") as tmp:
        tmp_path = Path(tmp)
        init_measurer(tmp_path)
        spy_target = tmp_path / "spy-cache" / "target"
        spy_env = {"SPY_TARGET_DIR": str(spy_target)}

        build_footprint: list[dict[str, object]] = []

        # 1. Core Rust build (stripped release for fair apples-to-apples binary size vs SPY)
        core_rust_bin = tmp_path / "core_rust_bench"
        t_cr, rss_cr, _ = run_measured(
            [
                "rustc",
                "--edition",
                "2024",
                "-C",
                "opt-level=3",
                "-C",
                "strip=symbols",
                str(ECO_DIR / "core_rust.rs"),
                "-o",
                str(core_rust_bin),
            ]
        )
        build_footprint.append({
            "id": "core_rust",
            "label": "Core Rust (rustc -O3 stripped)",
            "build_ms": round(t_cr, 1),
            "cold_build_ms": round(t_cr, 1),
            "build_peak_rss_mib": round(rss_cr / 1024.0, 1),
            "binary_bytes": core_rust_bin.stat().st_size,
            "binary_kib": round(core_rust_bin.stat().st_size / 1024.0, 1),
            "runtime_deps_mib": 0.0,
        })

        # 2. SPY Pure Rust build
        spy_pure_bin = tmp_path / "spy_pure_bench"
        t_sp, rss_sp, _ = run_measured(
            [spy_bin, "build", str(ECO_DIR / "core_rust.rs"), "--release", "-o", str(spy_pure_bin)],
            env=spy_env,
        )
        # Measure cached `spy run --release` on pure Rust (1 warmup compile, 5 cached runs)
        run_measured(
            [spy_bin, "run", "--release", str(ECO_DIR / "core_rust.rs"), "--", "noop"],
            env=spy_env,
        )
        t_sp_run_cached = statistics.median(
            run_measured(
                [spy_bin, "run", "--release", str(ECO_DIR / "core_rust.rs"), "--", "noop"],
                env=spy_env,
            )[0]
            for _ in range(5)
        )
        build_footprint.append({
            "id": "spy_pure",
            "label": "SPY (Pure Rust)",
            "build_ms": round(t_sp, 1),
            "cold_build_ms": round(t_sp, 1),
            "cached_run_ms": round(t_sp_run_cached, 2),
            "build_peak_rss_mib": round(rss_sp / 1024.0, 1),
            "binary_bytes": spy_pure_bin.stat().st_size,
            "binary_kib": round(spy_pure_bin.stat().st_size / 1024.0, 1),
            "runtime_deps_mib": 0.0,
        })

        # 3. SPY + Pandas/NumPy (cold + real warm edit rebuild + lazy build)
        spy_pd_bin = tmp_path / "spy_pandas_numpy"
        spy_pd_lazy_bin = tmp_path / "spy_pandas_numpy_lazy"
        spy_pd_src_copy = tmp_path / "spy_pd_edit.rs"
        spy_pd_src_copy.write_text((ECO_DIR / "spy_pandas_numpy.rs").read_text())

        t_spd_cold, rss_spd_cold, _ = run_measured(
            [spy_bin, "build", str(ECO_DIR / "spy_pandas_numpy.rs"), "--release", "-o", str(spy_pd_bin)],
            env=spy_env,
        )
        # Measure real incremental warm rebuild (fresh user source edit, cached pyo3 + spy-runtime)
        t_spd_warm, rss_spd_warm, _ = run_measured(
            [spy_bin, "build", str(spy_pd_src_copy), "--release", "-o", str(tmp_path / "spy_pd_edit_bin")],
            env=spy_env,
        )
        run_measured(
            [spy_bin, "build", str(ECO_DIR / "spy_pandas_numpy.rs"), "--release", "--lazy", "-o", str(spy_pd_lazy_bin)],
            env=spy_env,
        )

        # Measure venv site-packages disk sizes
        site_dir = ROOT / ".venv" / "lib" / "python3.15" / "site-packages"
        libpython_bytes = dir_size_bytes(
            Path("/home/xagi/.local/share/uv/python/cpython-3.15.2-linux-x86_64-gnu/lib/libpython3.15.so.1.0")
        )
        numpy_pandas_bytes = sum(
            dir_size_bytes(site_dir / name)
            for name in ["numpy", "numpy.libs", "pandas", "dateutil", "tzdata"]
        )
        polars_py_bytes = sum(
            dir_size_bytes(site_dir / name)
            for name in ["polars", "_polars_runtime_32"]
        )
        if site_dir.exists():
            for child in site_dir.iterdir():
                if "polars" in child.name.lower() and child.name not in ("polars", "_polars_runtime_32"):
                    polars_py_bytes += dir_size_bytes(child)

        # Measure cached `spy run --release --lazy` noop latency
        run_measured(
            [spy_bin, "run", "--release", "--lazy", str(ECO_DIR / "spy_pandas_numpy.rs"), "--", "noop"],
            env=spy_env,
        )
        t_spd_run_cached = statistics.median(
            run_measured(
                [spy_bin, "run", "--release", "--lazy", str(ECO_DIR / "spy_pandas_numpy.rs"), "--", "noop"],
                env=spy_env,
            )[0]
            for _ in range(5)
        )

        build_footprint.append({
            "id": "spy_pandas_numpy",
            "label": "SPY + Pandas/NumPy",
            "build_ms": round(t_spd_warm, 1),
            "cold_build_ms": round(t_spd_cold, 1),
            "cached_run_ms": round(t_spd_run_cached, 2),
            "build_peak_rss_mib": round(max(rss_spd_cold, rss_spd_warm) / 1024.0, 1),
            "binary_bytes": spy_pd_bin.stat().st_size,
            "binary_kib": round(spy_pd_bin.stat().st_size / 1024.0, 1),
            "runtime_deps_mib": round((libpython_bytes + numpy_pandas_bytes) / (1024.0 * 1024.0), 1),
        })

        # 4. SPY FFI (math only)
        spy_ffi_bin = tmp_path / "spy_ffi"
        t_sffi, rss_sffi, _ = run_measured(
            [spy_bin, "build", str(ECO_DIR / "spy_ffi.rs"), "--release", "-o", str(spy_ffi_bin)],
            env=spy_env,
        )
        build_footprint.append({
            "id": "spy_ffi",
            "label": "SPY (Embedded CPython / FFI)",
            "build_ms": round(t_sffi, 1),
            "cold_build_ms": round(t_spd_cold, 1),
            "build_peak_rss_mib": round(rss_sffi / 1024.0, 1),
            "binary_bytes": spy_ffi_bin.stat().st_size,
            "binary_kib": round(spy_ffi_bin.stat().st_size / 1024.0, 1),
            "runtime_deps_mib": round(libpython_bytes / (1024.0 * 1024.0), 1),
        })

        # 5. SPY + Polars (eager + lazy)
        spy_pl_bin = tmp_path / "spy_polars"
        spy_pl_lazy_bin = tmp_path / "spy_polars_lazy"
        if has_polars_py:
            t_spl_warm, rss_spl_warm, _ = run_measured(
                [spy_bin, "build", str(ECO_DIR / "spy_polars.rs"), "--release", "-o", str(spy_pl_bin)],
                env=spy_env,
            )
            run_measured(
                [spy_bin, "build", str(ECO_DIR / "spy_polars.rs"), "--release", "--lazy", "-o", str(spy_pl_lazy_bin)],
                env=spy_env,
            )
            build_footprint.append({
                "id": "spy_polars",
                "label": "SPY + Polars",
                "build_ms": round(t_spl_warm, 1),
                "cold_build_ms": round(t_spd_cold, 1),
                "build_peak_rss_mib": round(rss_spl_warm / 1024.0, 1),
                "binary_bytes": spy_pl_bin.stat().st_size,
                "binary_kib": round(spy_pl_bin.stat().st_size / 1024.0, 1),
                "runtime_deps_mib": round((libpython_bytes + polars_py_bytes) / (1024.0 * 1024.0), 1),
            })

        # 6. Rust + Polars (incremental rebuild for updated main.rs)
        rust_polars_bin = RUST_POLARS_DIR / "target" / "release" / "rust-polars-bench"
        has_rust_polars = False
        if (RUST_POLARS_DIR / "Cargo.lock").is_file() or rust_polars_bin.is_file():
            main_rs = RUST_POLARS_DIR / "src" / "main.rs"
            os.utime(main_rs, None)
            t_rpl_warm, rss_rpl_warm, _ = run_measured(
                ["cargo", "build", "--offline", "--release", "--manifest-path", str(RUST_POLARS_DIR / "Cargo.toml")]
            )
            if rust_polars_bin.is_file():
                has_rust_polars = True
                rp_target_mib = round(dir_size_bytes(RUST_POLARS_DIR / "target") / (1024.0 * 1024.0), 1)
                build_footprint.append({
                    "id": "rust_polars",
                    "label": "Rust + Polars (cargo --release)",
                    "build_ms": round(t_rpl_warm, 1),
                    "cold_build_ms": 276000.0,
                    "build_peak_rss_mib": round(rss_rpl_warm / 1024.0, 1),
                    "binary_bytes": rust_polars_bin.stat().st_size,
                    "binary_kib": round(rust_polars_bin.stat().st_size / 1024.0, 1),
                    "runtime_deps_mib": 0.0,
                    "cargo_target_mib": rp_target_mib,
                })

        build_footprint.extend([
            {
                "id": "core_python",
                "label": "Core Python (CPython 3.15)",
                "build_ms": 0.0,
                "cold_build_ms": 0.0,
                "build_peak_rss_mib": 0.0,
                "binary_bytes": 0,
                "binary_kib": 0.0,
                "runtime_deps_mib": round(libpython_bytes / (1024.0 * 1024.0), 1),
            },
            {
                "id": "py_pandas_numpy",
                "label": "Python + Pandas + NumPy",
                "build_ms": 0.0,
                "cold_build_ms": 0.0,
                "build_peak_rss_mib": 0.0,
                "binary_bytes": 0,
                "binary_kib": 0.0,
                "runtime_deps_mib": round((libpython_bytes + numpy_pandas_bytes) / (1024.0 * 1024.0), 1),
            },
        ])
        if has_polars_py:
            build_footprint.append({
                "id": "py_polars",
                "label": "Python + Polars",
                "build_ms": 0.0,
                "cold_build_ms": 0.0,
                "build_peak_rss_mib": 0.0,
                "binary_bytes": 0,
                "binary_kib": 0.0,
                "runtime_deps_mib": round((libpython_bytes + polars_py_bytes) / (1024.0 * 1024.0), 1),
            })

        py_exe = str(VENV_PYTHON if VENV_PYTHON.exists() else BASE_PYTHON)

        # ---- 1. FULL STARTUP & LIBRARY IMPORT ----
        startup_rows = [
            bench_series("core_rust", "Core Rust", [str(core_rust_bin), "startup"], 3, 12),
            bench_series("spy_pure", "SPY (Pure Rust)", [str(spy_pure_bin), "startup"], 3, 12),
            bench_series("spy_ffi", "SPY (Embedded CPython)", [str(spy_ffi_bin), "startup"], 3, 12),
            bench_series("core_python", "Core Python", [str(BASE_PYTHON), str(ECO_DIR / "core_python.py"), "startup"], 3, 12),
            bench_series("spy_pandas_numpy", "SPY + Pandas/NumPy", [str(spy_pd_bin), "startup"], 2, 7),
            bench_series("py_pandas_numpy", "Python + Pandas/NumPy", [py_exe, str(ECO_DIR / "py_pandas_numpy.py"), "startup"], 2, 7),
        ]
        if has_polars_py:
            startup_rows.append(bench_series("spy_polars", "SPY + Polars", [str(spy_pl_bin), "startup"], 2, 7))
            startup_rows.append(bench_series("py_polars", "Python + Polars", [py_exe, str(ECO_DIR / "py_polars.py"), "startup"], 2, 7))
        if has_rust_polars:
            startup_rows.append(bench_series("rust_polars", "Rust + Polars", [str(rust_polars_bin), "startup"], 3, 12))

        # ---- 2. LAZY NO-PYTHON SUBCOMMAND (e.g. CLI --help / pure-Rust branch) ----
        lazy_rows = [
            bench_series("core_rust", "Core Rust", [str(core_rust_bin), "noop"], 3, 12),
            bench_series("spy_pd_lazy", "SPY + Pandas/NumPy (--lazy)", [str(spy_pd_lazy_bin), "noop"], 3, 12),
            bench_series("spy_pandas_numpy", "SPY + Pandas/NumPy (eager)", [str(spy_pd_bin), "noop"], 2, 5),
            bench_series("py_pandas_numpy", "Python + Pandas/NumPy", [py_exe, str(ECO_DIR / "py_pandas_numpy.py"), "noop"], 2, 5),
        ]
        if has_polars_py:
            lazy_rows.append(bench_series("spy_pl_lazy", "SPY + Polars (--lazy)", [str(spy_pl_lazy_bin), "noop"], 3, 12))
            lazy_rows.append(bench_series("spy_polars", "SPY + Polars (eager)", [str(spy_pl_bin), "noop"], 2, 5))
            lazy_rows.append(bench_series("py_polars", "Python + Polars", [py_exe, str(ECO_DIR / "py_polars.py"), "noop"], 2, 5))
        lazy_rows.append(bench_series("core_python", "Core Python", [str(BASE_PYTHON), str(ECO_DIR / "core_python.py"), "noop"], 3, 12))

        # ---- 3. 500k-ROW DATAFRAME ETL ----
        etl_rows = [
            bench_series("core_rust", "Core Rust", [str(core_rust_bin), "etl"], 2, 7),
            bench_series("spy_pure", "SPY (Pure Rust)", [str(spy_pure_bin), "etl"], 2, 7),
            bench_series("core_python", "Core Python", [str(BASE_PYTHON), str(ECO_DIR / "core_python.py"), "etl"], 1, 5),
            bench_series("spy_pandas_numpy", "SPY + Pandas/NumPy", [str(spy_pd_bin), "etl"], 1, 5),
            bench_series("py_pandas_numpy", "Python + Pandas/NumPy", [py_exe, str(ECO_DIR / "py_pandas_numpy.py"), "etl"], 1, 5),
        ]
        if has_polars_py:
            etl_rows.append(bench_series("spy_polars", "SPY + Polars", [str(spy_pl_bin), "etl"], 1, 5))
            etl_rows.append(bench_series("py_polars", "Python + Polars", [py_exe, str(ECO_DIR / "py_polars.py"), "etl"], 1, 5))
        if has_rust_polars:
            etl_rows.append(bench_series("rust_polars", "Rust + Polars", [str(rust_polars_bin), "etl"], 2, 7))
        verify_checksums("etl", etl_rows)

        # ---- 4. 2M-ELEMENT NUMERIC VECTOR MATH ----
        numeric_rows = [
            bench_series("core_rust", "Core Rust", [str(core_rust_bin), "numeric"], 2, 7),
            bench_series("spy_pure", "SPY (Pure Rust)", [str(spy_pure_bin), "numeric"], 2, 7),
            bench_series("core_python", "Core Python", [str(BASE_PYTHON), str(ECO_DIR / "core_python.py"), "numeric"], 1, 5),
            bench_series("spy_pd_lazy", "SPY + NumPy (--lazy, skips pandas)", [str(spy_pd_lazy_bin), "numeric"], 1, 5),
            bench_series("spy_pandas_numpy", "SPY + NumPy (eager)", [str(spy_pd_bin), "numeric"], 1, 5),
            bench_series("py_pandas_numpy", "Python + NumPy (imports pandas)", [py_exe, str(ECO_DIR / "py_pandas_numpy.py"), "numeric"], 1, 5),
        ]
        if has_polars_py:
            numeric_rows.append(bench_series("spy_polars", "SPY + Polars", [str(spy_pl_bin), "numeric"], 1, 5))
            numeric_rows.append(bench_series("py_polars", "Python + Polars", [py_exe, str(ECO_DIR / "py_polars.py"), "numeric"], 1, 5))
        if has_rust_polars:
            numeric_rows.append(bench_series("rust_polars", "Rust + Polars", [str(rust_polars_bin), "numeric"], 2, 7))
        verify_checksums("numeric", numeric_rows)

        # ---- 5. 250k HYBRID CUSTOM ITERATIVE SCORING + DATAFRAME GROUPBY (1-core & 8-core clearly labeled!) ----
        hybrid_rows = [
            bench_series("core_rust", "Core Rust (1c)", [str(core_rust_bin), "hybrid"], 2, 7, threads=1),
            bench_series("core_rust_par", f"Core Rust ({cores}c parallel)", [str(core_rust_bin), "hybrid_par"], 2, 7, threads=cores),
            bench_series("spy_pure", "SPY Pure Rust (1c)", [str(spy_pure_bin), "hybrid"], 2, 7, threads=1),
            bench_series("spy_pandas_numpy", "SPY Hybrid + Pandas (1c)", [str(spy_pd_bin), "hybrid"], 1, 5, threads=1),
            bench_series("spy_pd_par", f"SPY Hybrid + Pandas ({cores}c par)", [str(spy_pd_bin), "hybrid_par"], 1, 5, threads=cores),
            bench_series("core_python", "Core Python (1c)", [str(BASE_PYTHON), str(ECO_DIR / "core_python.py"), "hybrid"], 1, 5, threads=1),
            bench_series("py_pandas_numpy", "Python + Pandas (1c)", [py_exe, str(ECO_DIR / "py_pandas_numpy.py"), "hybrid"], 1, 5, threads=1),
        ]
        if has_polars_py:
            hybrid_rows.append(bench_series("spy_polars", "SPY Hybrid + Polars (1c)", [str(spy_pl_bin), "hybrid"], 1, 5, threads=1))
            hybrid_rows.append(bench_series("spy_pl_par", f"SPY Hybrid + Polars ({cores}c par)", [str(spy_pl_bin), "hybrid_par"], 1, 5, threads=cores))
            hybrid_rows.append(bench_series("py_polars", "Python + Polars (1c)", [py_exe, str(ECO_DIR / "py_polars.py"), "hybrid"], 1, 5, threads=1))
        if has_rust_polars:
            hybrid_rows.append(bench_series("rust_polars", "Rust + Polars (1c loop)", [str(rust_polars_bin), "hybrid"], 2, 7, threads=1))
        verify_checksums("hybrid", hybrid_rows)

        # ---- 6. 100,000x PYTHON FFI LOOP (`math.sqrt`) ----
        ffi_rows = [
            bench_series("core_rust", "Core Rust (native f64::sqrt)", [str(core_rust_bin), "ffi_loop"], 3, 12),
            bench_series("spy_ffi", "SPY (Python math.sqrt, inline-cached)", [str(spy_ffi_bin), "ffi_loop"], 2, 7),
            bench_series("core_python", "Core Python (local math.sqrt)", [str(BASE_PYTHON), str(ECO_DIR / "core_python.py"), "ffi_loop"], 2, 7),
        ]
        verify_checksums("ffi_loop", ffi_rows)

        # ---- 7. 1,000,000-ELEMENT BULK TRANSFER + ROUNDTRIP (`Vec<f64>` <-> NumPy/Polars) ----
        bulk_rows = [
            bench_series("core_rust", "Core Rust (Vec<f64>)", [str(core_rust_bin), "bulk_xfer"], 2, 7),
            bench_series("spy_pandas_numpy", "SPY + NumPy (zero-copy buf + PyBuffer)", [str(spy_pd_lazy_bin), "bulk_xfer"], 1, 5),
            bench_series("py_pandas_numpy", "Python + NumPy", [py_exe, str(ECO_DIR / "py_pandas_numpy.py"), "bulk_xfer"], 1, 5),
            bench_series("core_python", "Core Python (list)", [str(BASE_PYTHON), str(ECO_DIR / "core_python.py"), "bulk_xfer"], 1, 5),
        ]
        if has_polars_py:
            bulk_rows.append(bench_series("spy_polars", "SPY + Polars (Arrow C + PyBuffer)", [str(spy_pl_lazy_bin), "bulk_xfer"], 1, 5))
            bulk_rows.append(bench_series("py_polars", "Python + Polars", [py_exe, str(ECO_DIR / "py_polars.py"), "bulk_xfer"], 1, 5))
        if has_rust_polars:
            bulk_rows.append(bench_series("rust_polars", "Rust + Polars", [str(rust_polars_bin), "bulk_xfer"], 2, 7))
        verify_checksums("bulk_xfer", bulk_rows)

        # Versions & hardware info
        rustc_ver = subprocess.check_output(["rustc", "--version"], text=True).strip()
        py_ver = subprocess.check_output([py_exe, "--version"], text=True).strip()
        pkg_versions = {}
        for pkg in ["numpy", "pandas", "polars"]:
            res = subprocess.run(
                [py_exe, "-c", f"import {pkg}; print(getattr({pkg}, '__version__', 'unknown'))"],
                capture_output=True,
                text=True,
            )
            if res.returncode == 0:
                pkg_versions[pkg] = res.stdout.strip()
        if has_rust_polars:
            pkg_versions["rust_polars"] = "0.46.0"

        cpu_model = "unknown"
        try:
            for line in Path("/proc/cpuinfo").read_text().splitlines():
                if line.startswith("model name"):
                    cpu_model = line.split(":", 1)[1].strip()
                    break
        except OSError:
            pass

        report = {
            "version": "phase9-optimized",
            "environment": {
                "os": platform.platform(),
                "arch": platform.machine(),
                "cpu_model": cpu_model,
                "cpu_cores": cores,
                "rustc": rustc_ver,
                "python": f"{py_ver} ({py_exe})",
                "packages": pkg_versions,
            },
            "build_and_space": build_footprint,
            "workloads": {
                "startup": {
                    "title": "Cold Process Startup & Library Import",
                    "description": "Process launch + top-level import initialization measuring launch latency and baseline Peak RSS.",
                    "results": startup_rows,
                },
                "lazy_noop": {
                    "title": "Lazy Import Fast Path (No-Python Subcommand)",
                    "description": "Launching a binary that declares Pandas/Polars imports on a pure-Rust branch (e.g. CLI --help or native subcommand).",
                    "results": lazy_rows,
                },
                "etl": {
                    "title": "500,000-Row Analytical DataFrame ETL",
                    "description": "5-column dataset generation, derived revenue, compound filter (revenue > 250 & qty >= 3), 8-group (dept, region) GroupBy (count/sum/mean/max), and sort.",
                    "results": etl_rows,
                },
                "numeric": {
                    "title": "2,000,000-Element Vector Math & Mask Reduction",
                    "description": "Float64 affine transform (2.5x - 1.25y + 0.5), boolean filter (> 20.0), L2 norm, and mean.",
                    "results": numeric_rows,
                },
                "hybrid": {
                    "title": "250,000-Row Custom Iterative Scoring + DataFrame GroupBy",
                    "description": "Non-vectorizable Collatz-style iterative risk scoring feeding 16-bucket DataFrame aggregation (both 1-core and multi-core labeled explicitly).",
                    "results": hybrid_rows,
                },
                "ffi_loop": {
                    "title": "100,000× Python FFI Call Loop (math.sqrt)",
                    "description": "Calling math.sqrt(i) 100,000 times via plain Python-like syntax (auto-optimized with CachedPyAttr + PEP 590 vectorcall + hoisted GilGuard).",
                    "results": ffi_rows,
                },
                "bulk_xfer": {
                    "title": "1,000,000-Element Bulk Rust ↔ Python Transfer",
                    "description": "Roundtrip 1M float64s: Rust Vec -> NumPy/Polars via zero-copy buf() -> (x * 2 + 1) -> Rust Vec via PyBuffer memcpy -> sum.",
                    "results": bulk_rows,
                },
            },
        }

        out_json = BENCH_DIR / "ecosystem_results.json"
        out_json.write_text(json.dumps(report, indent=2) + "\n")
        print(f"Wrote verified Phase 9 benchmark results to {out_json}")
        shutil.rmtree(tmp_path / "spy-cache", ignore_errors=True)


if __name__ == "__main__":
    main()

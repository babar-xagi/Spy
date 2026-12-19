import math
import sys
import time


def run_startup() -> None:
    print("ok")


def run_etl() -> None:
    t0 = time.perf_counter()
    n = 500_000
    # 32 groups: (dept_id in 0..7, region_id in 0..3) -> index = dept*4 + region
    counts = [0] * 32
    sums = [0.0] * 32
    maxs = [0.0] * 32
    filtered_rows = 0

    for i in range(n):
        qty = 1 + (i % 10)
        if qty < 3:
            continue
        price = 10.0 + ((i * 17 + 11) % 200) * 1.25
        discount = ((i * 3) % 20) * 0.01
        rev = price * qty * (1.0 - discount)
        if rev > 250.0:
            dept = (i * 7 + 3) % 8
            region = (i * 13 + 5) % 4
            idx = (dept << 2) | region
            counts[idx] += 1
            sums[idx] += rev
            if rev > maxs[idx]:
                maxs[idx] = rev
            filtered_rows += 1

    groups = [(sums[g], counts[g], sums[g] / counts[g], maxs[g]) for g in range(32) if counts[g] > 0]
    groups.sort(key=lambda r: r[0], reverse=True)
    top_sum = groups[0][0]
    total_sum = sum(r[0] for r in groups)
    ms = (time.perf_counter() - t0) * 1000.0
    print(f"COMPUTE_MS={ms:.3f} GROUPS={len(groups)} ROWS={filtered_rows} TOP_SUM={top_sum:.2f} TOTAL_SUM={total_sum:.2f}")


def run_numeric() -> None:
    t0 = time.perf_counter()
    n = 2_000_000
    count = 0
    sq_sum = 0.0
    val_sum = 0.0
    for i in range(n):
        x = (i % 1000) * 0.05
        y = ((i * 7) % 1000) * 0.03
        z = 2.5 * x - 1.25 * y + 0.5
        if z > 20.0:
            count += 1
            val_sum += z
            sq_sum += z * z
    norm = math.sqrt(sq_sum)
    mean = val_sum / count
    ms = (time.perf_counter() - t0) * 1000.0
    print(f"COMPUTE_MS={ms:.3f} COUNT={count} NORM={norm:.2f} MEAN={mean:.4f}")


def run_hybrid() -> None:
    t0 = time.perf_counter()
    n = 250_000
    bucket_sum = [0.0] * 16
    bucket_max = [0] * 16
    for i in range(n):
        x = (i % 50_000) + 1
        steps = 0
        while x > 1 and steps < 500:
            if (x & 1) == 0:
                x >>= 1
            else:
                x = 3 * x + 1
            steps += 1
        score = steps * (1.0 + (i % 7) * 0.1)
        b = i & 15
        bucket_sum[b] += score
        if steps > bucket_max[b]:
            bucket_max[b] = steps
    max_steps = max(bucket_max)
    total_score = sum(bucket_sum)
    ms = (time.perf_counter() - t0) * 1000.0
    print(f"COMPUTE_MS={ms:.3f} BUCKETS=16 MAX_STEPS={max_steps} TOTAL_SCORE={total_score:.2f}")


def run_ffi_loop() -> None:
    t0 = time.perf_counter()
    sqrt = math.sqrt
    total = 0.0
    for i in range(1, 100_001):
        total += sqrt(float(i))
    ms = (time.perf_counter() - t0) * 1000.0
    print(f"COMPUTE_MS={ms:.3f} SUM={total:.4f}")


def run_bulk_xfer() -> None:
    t0 = time.perf_counter()
    n = 1_000_000
    vals = [(i % 1000) * 0.25 for i in range(n)]
    out = [v * 2.0 + 1.0 for v in vals]
    total = sum(out)
    ms = (time.perf_counter() - t0) * 1000.0
    print(f"COMPUTE_MS={ms:.3f} LEN={len(out)} SUM={total:.2f}")


if __name__ == "__main__":
    mode = sys.argv[1] if len(sys.argv) > 1 else "startup"
    {
        "noop": run_startup,
        "startup": run_startup,
        "etl": run_etl,
        "numeric": run_numeric,
        "hybrid": run_hybrid,
        "ffi_loop": run_ffi_loop,
        "bulk_xfer": run_bulk_xfer,
    }[mode]()

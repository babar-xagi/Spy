n = 10_000
table = {}
for i in range(n):
    table[f"k_{i}"] = {"val": i * 3}

total = 0
for i in range(n):
    total += table[f"k_{i}"]["val"]

print(f"total={total}")

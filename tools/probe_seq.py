import json
import sys
from collections import Counter

PATH = sys.argv[1]
SLOT = int(sys.argv[2]) if len(sys.argv) > 2 else 1

rows = []
with open(PATH, encoding="utf-8") as f:
    for line in f:
        try:
            r = json.loads(line)
        except Exception:
            continue
        if r.get("type") != "USERCMD" or r.get("slot") != SLOT:
            continue
        kv = {}
        for p in r.get("text", "").split(" "):
            if "=" in p:
                k, v = p.split("=", 1)
                kv[k] = v
        rows.append((
            r["seq"], r["t"],
            int(kv.get("n", 0) or 0), int(kv.get("t", 0) or 0),
            kv.get("va", ""), kv.get("md", ""), int(kv.get("b", 0) or 0),
        ))

print(f"{len(rows)} cmds for slot {SLOT}")

# distribution of (dn, dt)
pairs = Counter()
for i in range(1, len(rows)):
    dn = rows[i][2] - rows[i - 1][2]
    dt = rows[i][3] - rows[i - 1][3]
    pairs[(dn, dt)] += 1
print("top (dn,dt) pairs:", pairs.most_common(8))

# how are duplicates distributed in time? print a window around a run of dn==0
run = 0
shown = 0
for i in range(1, len(rows)):
    dn = rows[i][2] - rows[i - 1][2]
    if dn <= 0:
        run += 1
    else:
        run = 0
    if run == 3 and shown < 3:
        shown += 1
        print("\n--- window with 3+ duplicate cmdnums ---")
        for j in range(max(0, i - 6), min(len(rows), i + 6)):
            print(f"  seq={rows[j][0]} ms={rows[j][1]} n={rows[j][2]} t={rows[j][3]} md={rows[j][5]} b={rows[j][6]}")

# mouse delta distribution
mdz = sum(1 for r in rows if r[5] in ("0,0",))
print(f"\nmd == 0,0 : {mdz}/{len(rows)} ({100.0*mdz/len(rows):.1f}%)")

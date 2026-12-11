import json
import math
import sys
from collections import Counter, defaultdict
from pathlib import Path

POST_ROOT = Path(__file__).resolve().parent.parent
PATH = sys.argv[1] if len(sys.argv) > 1 else str(POST_ROOT / "dist" / "l4ac" / "session.jsonl")
IN_ATTACK = 1
IN_JUMP = 2


def kv(text):
    out = {}
    for p in text.split(" "):
        if "=" in p:
            k, v = p.split("=", 1)
            out[k] = v
    return out


def v3(s):
    try:
        a = [float(x) for x in s.split(",")]
        return a if len(a) == 3 else None
    except Exception:
        return None


def wrap(d):
    while d > 180:
        d -= 360
    while d < -180:
        d += 360
    return d


cmds = defaultdict(list)   # slot -> [(seq, t_ms, tick, n, va, md, b, mv)]
eyes = defaultdict(list)   # slot -> [(seq, t_ms, tick, eye)]
with open(PATH, encoding="utf-8") as f:
    for line in f:
        try:
            r = json.loads(line)
        except Exception:
            continue
        text = r.get("text", "")
        if r["type"] == "USERCMD":
            k = kv(text)
            va = v3(k.get("va", ""))
            mv = v3(k.get("mv", ""))
            if va is None:
                continue
            md = k.get("md", "0,0").split(",")
            cmds[r["slot"]].append((
                r["seq"], r["t"], r["tick"],
                int(k.get("n", 0) or 0), va,
                (int(md[0]), int(md[1])) if len(md) == 2 else (0, 0),
                int(k.get("b", 0) or 0), mv or [0, 0, 0],
            ))
        elif r["type"] == "PLAYER_EYE":
            k = kv(text)
            e = v3(k.get("eye", ""))
            if e:
                eyes[r["slot"]].append((r["seq"], r["t"], r["tick"], e))

for slot in sorted(cmds):
    c = cmds[slot]
    if len(c) < 100:
        continue
    print(f"=== slot {slot}: {len(c)} cmds, {len(eyes[slot])} eye samples ===")

    # --- 1. replay the ROTATION rule exactly as the detector does
    last_yaw = None
    snaps = []
    fired = 0
    for seq, t, tick, n, va, md, b, mv in c:
        dyaw = abs(wrap(va[1] - last_yaw)) if last_yaw is not None else 0.0
        if dyaw >= 30.0 and abs(md[1]) <= 1 and abs(md[0]) <= 1:
            snaps.append(t)
        last_yaw = va[1]
        snaps = [x for x in snaps if t - x <= 10000]
        if len(snaps) >= 5:
            fired += 1
            snaps = []
    print(f"  ROTATION would fire {fired} times (5 jumps/10s)")

    # --- 2. fire-edge spike: big turn on the shot, angle returns within k cmds
    spikes = 0
    detail = Counter()
    idx = {seq: i for i, (seq, *_rest) in enumerate(c)}
    for i in range(1, len(c) - 4):
        seq, t, tick, n, va, md, b, mv = c[i]
        prev_b = c[i - 1][6]
        if not (b & IN_ATTACK) or (prev_b & IN_ATTACK):
            continue
        pva = c[i - 1][4]
        dyaw = abs(wrap(va[1] - pva[1]))
        if dyaw < 10.0:
            continue
        returned = None
        for k in range(1, 4):
            back = abs(wrap(c[i + k][4][1] - pva[1]))
            if back <= 4.0:
                returned = k
                break
        if returned is not None:
            spikes += 1
            detail[round(dyaw / 10) * 10] += 1
    print(f"  fire-edge spikes that snap back within 3 cmds: {spikes}  {dict(sorted(detail.items()))}")

    # --- 3. movement speed from 5 Hz eye samples
    sp = []
    for i in range(1, len(eyes[slot])):
        _, t0, _, e0 = eyes[slot][i - 1]
        _, t1, _, e1 = eyes[slot][i]
        dt = (t1 - t0) / 1000.0
        if dt <= 0.01:
            continue
        d = math.dist(e0, e1)
        sp.append(d / dt)
    if sp:
        sp.sort()
        n = len(sp)
        q = lambda p: sp[min(n - 1, int(n * p))]
        over = sum(1 for x in sp if x > 450)
        print(f"  speed ups: p50={q(0.5):.0f} p90={q(0.9):.0f} p99={q(0.99):.0f} max={sp[-1]:.0f} (>450: {over}/{n})")

    # --- 4. tick / cmdnum anomalies
    dt_hist = Counter()
    for i in range(1, len(c)):
        dt_hist[c[i][2] - c[i - 1][2]] += 1
    print(f"  tick step hist (top5): {dt_hist.most_common(5)}")
    print()

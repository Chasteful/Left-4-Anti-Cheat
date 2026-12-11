"""Analyse L4AC session recording (session.jsonl).

Usage:
    python analyze_session.py <session.jsonl> [slot]

Prints, per player slot, the statistics the detection rules are tuned against:

  * fire edges (IN_ATTACK 0->1) and the view angle delta that produced them
  * mouse delta reported by the client at those edges
  * aim error: angle between the shot direction and the nearest enemy eye
  * tick / cmdnum step distribution (tickbase, TimerSpeed, cmd replay)
  * button histogram and movement magnitudes

The point is to see what a real cheat looks like in this data before writing a
rule, instead of guessing thresholds.
"""

import json
import math
import sys
from collections import Counter, defaultdict

IN_ATTACK = 1 << 0
IN_JUMP = 1 << 1
IN_DUCK = 1 << 2


def parse_kv(text):
    out = {}
    for part in text.split(" "):
        if "=" in part:
            k, v = part.split("=", 1)
            out[k] = v
    return out


def vec3(s):
    try:
        a = [float(x) for x in s.split(",")]
        return a if len(a) == 3 else None
    except ValueError:
        return None


def forward(eye, va):
    yaw = math.radians(va[1])
    pitch = math.radians(va[0])
    cp = math.cos(pitch)
    return [cp * math.cos(yaw), cp * math.sin(yaw), -math.sin(pitch)]


def angle_between(a, b):
    dot = sum(x * y for x, y in zip(a, b))
    n = math.sqrt(sum(x * x for x in a)) * math.sqrt(sum(y * y for y in b))
    if n == 0:
        return 180.0
    return math.degrees(math.acos(max(-1.0, min(1.0, dot / n))))


def wrap_deg(d):
    while d > 180.0:
        d -= 360.0
    while d < -180.0:
        d += 360.0
    return d


class Slot:
    def __init__(self):
        self.cmds = []          # (seq, tick, va, md, buttons, mv)
        self.eye = []           # (seq, eye, va)
        self.name = ""


def main():
    if len(sys.argv) < 2:
        print(__doc__)
        return 1
    path = sys.argv[1]
    only = int(sys.argv[2]) if len(sys.argv) > 2 else None

    slots = defaultdict(Slot)
    types = Counter()

    with open(path, "r", encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            try:
                rec = json.loads(line)
            except json.JSONDecodeError:
                continue
            t = rec.get("type", "")
            types[t] += 1
            slot = rec.get("slot", 0)
            text = rec.get("text", "")
            if t == "USERCMD":
                kv = parse_kv(text)
                va = vec3(kv.get("va", ""))
                md = kv.get("md", "0,0").split(",")
                mv = vec3(kv.get("mv", ""))
                if va is None:
                    continue
                slots[slot].cmds.append((
                    rec.get("seq", 0),
                    int(kv.get("t", "0") or 0),
                    va,
                    (int(md[0]), int(md[1])) if len(md) == 2 else (0, 0),
                    int(kv.get("b", "0") or 0),
                    mv or [0, 0, 0],
                    int(kv.get("n", "0") or 0),
                ))
            elif t == "PLAYER_EYE":
                kv = parse_kv(text)
                eye = vec3(kv.get("eye", ""))
                va = vec3(kv.get("va", ""))
                if eye and va:
                    slots[slot].eye.append((rec.get("seq", 0), eye, va))
            elif t == "PLAYER_INFO":
                kv = parse_kv(text)
                slots[slot].name = kv.get("name", "")

    print(f"file: {path}")
    print("event types:", dict(types))
    print()

    for slot in sorted(slots):
        if only is not None and slot != only:
            continue
        s = slots[slot]
        if not s.cmds:
            continue
        name = s.name or f"slot{slot}"
        print(f"=== slot {slot} ({name}) cmds={len(s.cmds)} eyes={len(s.eye)} ===")

        # --- tick / cmdnum steps
        ticks = []
        nums = []
        for i in range(1, len(s.cmds)):
            dt = s.cmds[i][1] - s.cmds[i - 1][1]
            dn = s.cmds[i][6] - s.cmds[i - 1][6]
            if -1000 < dt < 1000:
                ticks.append(dt)
            if -100 < dn < 100:
                nums.append(dn)
        if ticks:
            c = Counter(ticks).most_common(4)
            print(f"  tick step  : {c}  (min={min(ticks)} max={max(ticks)})")
        if nums:
            c = Counter(nums).most_common(4)
            print(f"  cmdnum step: {c}  (min={min(nums)} max={max(nums)})")

        # --- buttons
        hist = Counter()
        for c in s.cmds:
            b = c[4]
            if b & IN_ATTACK:
                hist["ATTACK"] += 1
            if b & IN_JUMP:
                hist["JUMP"] += 1
            if b & IN_DUCK:
                hist["DUCK"] += 1
            if b & 0x400000:
                hist["BIT22"] += 1
        print(f"  buttons    : {dict(hist)}")

        # --- fire edges: angle delta and mouse input
        edges = []
        for i in range(1, len(s.cmds)):
            prev_b = s.cmds[i - 1][4]
            b = s.cmds[i][4]
            if (b & IN_ATTACK) and not (prev_b & IN_ATTACK):
                pva, va = s.cmds[i - 1][2], s.cmds[i][2]
                dyaw = abs(wrap_deg(va[1] - pva[1]))
                dpitch = abs(va[0] - pva[0])
                md = s.cmds[i][3]
                edges.append((s.cmds[i][0], dyaw, dpitch, md, va))
        big = [e for e in edges if (e[1] >= 15.0 or e[2] >= 10.0) and abs(e[3][0]) <= 2 and abs(e[3][1]) <= 2]
        print(f"  fire edges : {len(edges)}  with >=15deg turn and no mouse: {len(big)}")
        for e in big[:8]:
            print(f"    seq={e[0]} dyaw={e[1]:.1f} dpitch={e[2]:.1f} md={e[3]} va={e[4]}")

        # --- aim error at fire edges against the nearest enemy eye
        eyes = s.eye
        hits = []
        for seq, dyaw, dpitch, md, va in edges:
            fwd = forward(None, va)
            best = (180.0, None)
            for eseq, eye, eva in eyes:
                if abs(eseq - seq) > 60:      # ~1.5 s of events
                    continue
                d = angle_between(fwd, eye)
                if d < best[0]:
                    best = (d, eye)
            if best[1] is not None and best[0] < 5.0:
                hits.append((seq, dyaw, dpitch, md, best[0]))
        print(f"  fire edges aimed within 5deg of an enemy eye: {len(hits)}")
        for h in hits[:8]:
            print(f"    seq={h[0]} dyaw={h[1]:.1f} dpitch={h[2]:.1f} md={h[3]} err={h[4]:.2f}")
        print()
    return 0


if __name__ == "__main__":
    sys.exit(main())

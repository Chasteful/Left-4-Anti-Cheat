#!/usr/bin/env node
// Slices a recorded L4AC session (session.jsonl) into a replay-regression case.
//
// The recordings used here are real captures from a live dedicated server; no
// case content is invented. This script only cuts a window around an event the
// recording demonstrably contains, so the fixture stays traceable back to the
// capture it came from (see tests/replay/README.md).
//
//   node tests/replay/slice_session.mjs --input <session.jsonl> \
//        --detect teleport|aim|rate|quiet --out <case>/session.jsonl \
//        [--before 200] [--after 200] [--length 3000]
//
// `t` is rebased so the window starts at 0: the detector uses recorded time,
// never the wall clock, and a fixture should not depend on machine uptime.

import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { dirname } from 'node:path';

const args = process.argv.slice(2);
const opt = (name, fallback) => {
  const i = args.indexOf(`--${name}`);
  return i >= 0 ? args[i + 1] : fallback;
};

const input = opt('input');
let detect = opt('detect', 'quiet');
const out = opt('out');
let before = Number(opt('before', 200));
const after = Number(opt('after', 200));
const length = Number(opt('length', 3000));
const startAt = opt('start', null);

if (!input || !out) {
  console.error('usage: slice_session.mjs --input <session.jsonl> --detect <kind> --out <file>');
  process.exit(2);
}

const raw = readFileSync(input, 'utf8').split(/\r?\n/).filter((l) => l.trim().length > 0);
// A capture can end mid-line when the recorder is killed, so a damaged line is
// reported and skipped instead of aborting the slice. The repo's own recorder
// always writes whole lines; this only excuses legacy captures.
let damaged = 0;
const events = [];
raw.forEach((line, i) => {
  try {
    events.push({ ...JSON.parse(line), line: i });
  } catch {
    damaged += 1;
  }
});
if (damaged > 0) console.error(`skipped ${damaged} damaged line(s) in ${input}`);

const kv = (text, key) => {
  const m = new RegExp(`(?:^| )${key}=([^ ]+)`).exec(text || '');
  return m ? m[1] : null;
};
const nums = (text, key, n) => {
  const v = kv(text, key);
  if (!v) return null;
  const parts = v.split(',').map(Number);
  return parts.length === n && parts.every(Number.isFinite) ? parts : null;
};

function findTeleport() {
  const last = new Map();
  for (let i = 0; i < events.length; i++) {
    const ev = events[i];
    if (ev.type !== 'PLAYER_EYE') continue;
    const eye = nums(ev.text, 'eye', 3);
    if (!eye) continue;
    const prev = last.get(ev.slot);
    if (prev) {
      const dt = (ev.t - prev.t) / 1000;
      const dist = Math.hypot(eye[0] - prev.eye[0], eye[1] - prev.eye[1], eye[2] - prev.eye[2]);
      if (dt > 0 && dt <= 0.6 && dist >= 700) return i;
    }
    last.set(ev.slot, { t: ev.t, eye });
  }
  return -1;
}

function findAimSnap() {
  const yaw = new Map();
  for (let i = 0; i < events.length; i++) {
    const ev = events[i];
    if (ev.type !== 'USERCMD') continue;
    const va = nums(ev.text, 'va', 3);
    const buttons = Number(kv(ev.text, 'b') ?? 0);
    const mouse = Number(kv(ev.text, 'i') ?? 0);
    if (!va || !(buttons & 1) || mouse !== 0) continue;
    const prev = yaw.get(ev.slot);
    if (prev !== undefined) {
      let d = Math.abs(va[1] - prev);
      if (d > 180) d = 360 - d;
      if (d >= 30) return i;
    }
    yaw.set(ev.slot, va[1]);
  }
  return -1;
}

function findRate() {
  const stamps = [];
  for (let i = 0; i < events.length; i++) {
    const ev = events[i];
    if (ev.type !== 'USERCMD_BATCH') continue;
    stamps.push({ i, t: ev.t, num: Number(kv(ev.text, 'numcmds') ?? 0) });
  }
  // two consecutive one second windows with an average above 1.35 cmds/tick
  for (let k = 5; k < stamps.length - 5; k++) {
    const start = stamps[k].t;
    const win = stamps.filter((s) => s.t >= start && s.t < start + 1000);
    if (win.length < 4) continue;
    const cmds = win.reduce((a, s) => a + s.num, 0);
    if (cmds / 30 >= 1.35) return stamps[k].i;
  }
  return -1;
}

/// A disconnect followed by a connect on the same seat: the fixture for the
/// "a slot is a seat, not a player" session-isolation tests.
function findReconnect() {
  for (let i = 0; i < events.length; i++) {
    if (events[i].type !== 'PLAYER_DISCONNECT') continue;
    for (let j = i + 1; j < Math.min(events.length, i + 4000); j++) {
      if (events[j].type === 'PLAYER_CONNECT' && events[j].slot === events[i].slot) return i;
    }
  }
  return -1;
}

const finders = { teleport: findTeleport, aim: findAimSnap, rate: findRate, reconnect: findReconnect };
let anchor = -1;
if (startAt !== null) {
  // explicit window: --start N --length M, used when the window was chosen
  // from an alert map of the whole capture.
  anchor = Number(startAt);
  before = 0;
  detect = 'quiet';
} else if (detect === 'quiet') {
  anchor = before;
} else {
  const finder = finders[detect];
  if (!finder) {
    console.error(`unknown --detect ${detect}`);
    process.exit(2);
  }
  anchor = finder();
  if (anchor < 0) {
    console.error(`no ${detect} candidate in ${input}`);
    process.exit(1);
  }
}

const start = Math.max(0, anchor - before);
const end = detect === 'quiet' ? Math.min(events.length, anchor + length) : Math.min(events.length, anchor + after);
const slice = events.slice(start, end);
const base = slice[0].t;

mkdirSync(dirname(out), { recursive: true });
const body = slice
  .map((ev) => {
    const copy = { t: ev.t - base, seq: ev.seq, type: ev.type, slot: ev.slot, tick: ev.tick, ts: ev.ts, text: ev.text };
    return JSON.stringify(copy);
  })
  .join('\n');
writeFileSync(out, body + '\n');
console.log(
  `${detect}: anchor event #${anchor} (${events[anchor]?.type ?? 'start'}), wrote ${slice.length} events to ${out}`
);

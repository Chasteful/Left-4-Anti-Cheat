# Replay regression cases

Each directory here is one case: a `manifest.json` plus the recorded event
stream it names (`session.jsonl` by default). `cargo run -p xtask -- test` and
`l4ac --replay-dir tests/replay` run all of them through the *current* detection
engine, so a rule change, a weight change, or a clock change that alters a
verdict shows up as a FAIL with the expected and observed numbers.

The manifests are committed; the recordings are **not**. Sessions come from real
servers and carry real steam ids, so they stay on the machine that captured
them. A checkout without any recording skips the replay test with a message; as
soon as one recording is installed the corpus is strict again — a case whose
`session` file is missing is an error, never a pass.

```
tests/replay/
  aim/          view-angle rules (AIM_SNAP, AIMLOCK, AIM_AT_FIRE)
  movement/     position rules (MOVE_SPOOF, TELEPORT, SPEED_HACK)
  network/      command-rate rules (CMD_RATE, CMD_BURST, CMD_FLOOD, CMD_SEQ)
  gameplay/     ordinary play that must stay quiet
```

## Manifest format

```json
{
  "name": "aim_snap_case_001",
  "category": "aim",
  "description": "what this case locks, and where the recording came from",
  "expected": { "AIM_SNAP": 2, "AIMLOCK": false },
  "absent": ["AIM_AT_FIRE"],
  "vl": { "1": 2 },
  "min_vl": { "1": 1 }
}
```

* `expected` — a boolean means "must fire / must stay quiet", a number means the
  exact alert count for that rule.
* `absent` — same as `expected: false`, kept for lists that are read as a group.
* `vl` — exact violation-level per slot at the end of the session.
* `min_vl` — lower bound, for captures whose score depends on optional rules.
* `first_tick` — optional `{ "RULE": tick }` pinning the first detection tick.
* `session` — optional file name, relative to the case directory.
* `weights` — optional `{ "RULE": vl }` overriding the default rule weights for
  this case only.

Cases never read the wall clock: replay feeds the recorded `t` milliseconds into
the detector, so a case passes or fails identically on a fast or a loaded
machine. Cases are also hermetic with respect to configuration: `--replay-dir`
starts from the built-in default weights and applies only the case's own
`weights`, so editing the live `configs.toml` (or the WebUI) cannot change a
regression verdict.

## Installing the local corpus

The recordings ship with the source captures, not with git. Drop a slice in
place with:

```
node tests/replay/slice_session.mjs --input <capture.jsonl> \
    --start <event index> --length <events> --out <case>/session.jsonl
```

| case | source window | what it locks |
| --- | --- | --- |
| `aim/aim_snap_case_001` | events 2200–2440 | two view snaps with no mouse input, one AIM_SNAP each |
| `movement/move_spoof_case_001` | events 1436–1472 | three move vectors above the engine clamp |
| `network/normal_commands_case_001` | events 12482–14482 | ordinary command flow: no network rule fires |
| `gameplay/normal_play_case_001` | events 12500–15500 | three thousand events of ordinary play: nothing fires |

The slices are trimmed to the events each case needs; `slice_session.mjs`
rebases the `t` field so a slice starts at zero.

## Adding a case

1. Record a session (`session.jsonl` next to the daemon) or pick a window from an
   existing capture.
2. Cut the smallest window that shows the behaviour, with `slice_session.mjs`.
3. Add `manifest.json` with the *observed* result of the current engine — but
   only after confirming the behaviour is actually what you intend to lock.
4. Run `l4ac --replay-dir tests/replay` and make sure every case passes.

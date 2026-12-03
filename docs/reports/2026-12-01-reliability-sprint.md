# Reliability & Replay Regression Sprint — 2026-12-01

Scope: the daily engineering task in `C:\Community\Task.txt` (sections A–E) and its
five deliverables. No detection rule, threshold or violation-level policy was
added or changed; the C++/Rust shared memory *layout* is untouched (the
publication and bounds handling around it is fixed), and the replay file format
is byte-compatible with what the previous build recorded.

Deliverable map: **A** session isolation → §A, **B** IPC reliability report → §D,
**C** replay regression + **D** config consistency → §B and §C, **E** test report →
§E, remaining issues → §F, git summary → §G.

---

## A. Player session identity isolation — implementation summary

**Problem.** Every rule kept its history in a `HashMap<u32, …>` keyed by the
engine *slot*. A player who left and a player who joined the same slot shared one
history: aim baselines, command-rate windows, accumulated violation level (VL) and
the punish bookkeeping all carried over. The wire format had no session identity
at all, so the consumer could not tell a reconnect from the same player standing
still.

**Design.**

* `detector::SessionId(u64)` is allocated by the detector, never by the engine: a
  session begins on `PLAYER_CONNECT`, on a player-info record whose SteamID
  replaces a known one (engine reconnect without a disconnect), and ends on
  `PLAYER_DISCONNECT`, on slot reuse, on a server restart, or when the daemon
  loses the producer. `SlotState` carries its `session`; `Alert` and the punish
  record carry the session that produced them.
* `begin_session` files an *End* for the old session and a *Begin* for the new
  one, and calls `Check::forget(slot)` on **every** rule, so no per-slot history
  (aim baseline, move baseline, teleport anchor, command windows, fire edges) can
  leak into the next occupant. `Detector::end_all_sessions()` does the same for
  every seat when the producer goes away.
* Session events are drained by the reader (`Detector::drain_session_events`)
  into `Shared::sessions`, so the API can name the session a player row belongs
  to, and `Policy::forget(slot)` is driven by the same events.
* `Policy` no longer suppresses a kick forever per slot: `kicked` is now
  `HashMap<u32, (SessionId, u32)>`, so a new session on a previously punished slot
  can be punished again while a second alert in the *same* session still cannot
  double-kick.
* Bots get sessions too (tracked, no SteamID); SteamID `0`/missing never merges
  sessions — only a *different non-zero* SteamID can replace one.
* Ordering fix: a disconnect is handled before the "create session if missing"
  step, and a connect is handled before the spawn-grace gate. Otherwise a
  reconnecting player inherited a fresh session created by a stray event, or the
  connect-flood rule was bypassed. Connect is exempt from the 5 s spawn grace for
  that reason — command rules are not.

**Files:** `rust/l4ac/src/detector.rs`, `policy.rs`, `state.rs`, `web.rs`,
`main.rs`. **Tests:** 8 unit tests in `detector.rs` plus 5 integration tests in
`rust/l4ac/tests/session_isolation.rs`, driven by a real disconnect/reconnect
window cut from a real capture.

---

## B. Replay regression framework — implementation summary

**Problem.** `--replay` printed alerts, and nothing compared them to anything. The
detector also read the wall clock (`Instant::elapsed`) inside its rate rules, so a
replay of an hour-long capture completed in seconds and every rate window
collapsed — a replay could not reproduce the live verdict at all.

**Design.**

* `clock::Stamp` (milliseconds, monotonic) replaces `Instant` in the detector.
  Live events are stamped from the ring record; replay stamps from the recorded
  `t`. The rules are unchanged apart from where they get their timestamps.
* `replay::load_session` reads the recorder's JSONL, keeps file order, and
  reports damaged lines instead of silently dropping them (`Capture{events,
  damaged}`).
* `replay::run_session(events, weights, grace)` drives the *current* engine with a
  fresh detector and no sleeps, so two runs of the same file always produce the
  same alerts and ticks (`deterministic_replay` test).
* `replay::load_cases(root)` walks `tests/replay/**/manifest.json`. A manifest may
  pin booleans, exact counts, absent rules, final VL (`vl`), a floor (`min_vl`),
  the first detection tick (`first_tick`) and its own rule `weights`. A case whose
  session file is missing is an error — never a silent pass.
* Cases are hermetic: `--replay-dir` starts from the built-in default weights and
  applies only the case's `weights`, so a live `configs.toml` or a WebUI edit cannot
  change a regression verdict.
* `l4ac --replay-dir tests/replay` prints one `PASS`/`FAIL` line per case and a
  summary, exits non-zero on any failure, and is wired into
  `cargo run -p xtask -- test`.
* `tests/replay/slice_session.mjs` cuts windows out of a capture (and skips
  damaged lines), so fixtures are real events, never hand-written ones.

**Checked-in cases** (provenance table in `tests/replay/README.md`):
`aim/aim_snap_case_001`, `movement/move_spoof_case_001`,
`network/normal_commands_case_001`, `gameplay/normal_play_case_001`, all cut from
the two real 2026-11-29 captures.

---

## C. Config consistency — implementation summary

**Problem.** `POST /api/config` mutated the live `Policy` in memory and *then*
tried to save; a failed save left memory and disk disagreeing while the UI only
saw `ok:false`. Values were never validated (`kick_vl=0` would kick every player
on the first flag). Disabling a rule left its buffered state behind. Weights and
the kick threshold could be read at different moments for the same event.

**Design.**

* `Config::validate` rejects `kick_vl == 0`, absurd thresholds, an oversized or
  control-character notice and absurd weights.
* `Policy::apply_config(candidate, path)` validates, writes the file, and only
  then swaps the in-memory config — a rejected or failed edit cannot change
  behaviour.
* `/api/config` builds a `Config` candidate from the form, applies it with
  `apply_config`, and bumps the weights generation **only on success**; parse
  errors are reported per field.
* `Detector::set_weight` clears a rule's buffered state when it is disabled, and
  the fan-out skips weight `0`, so a disabled rule neither scores nor keeps state.
* The reader snapshots weights **and** `kick_vl` under the same generation, and
  `Policy::on_alerts_with` judges a flag with that snapshot, so one event is never
  half-judged by an old config and half by a new one.
* The feed exposes `corrupt`/`stale` and a per-player `session` so the operator can
  see the state the daemon is actually in.

**Files:** `policy.rs`, `web.rs`, `detector.rs`, `main.rs`. **Tests:** validation
rejects unusable values; a failed write leaves memory untouched; an invalid config
is rejected before the write; a zero weight disables a rule; the snapshotted
threshold decides for that event; a kicked slot can be kicked again in a new
session.

---

## D. Reliability report — shared memory IPC

Reviewed both directions of both rings. Findings, in severity order:

1. **Publication relied on a barrier alone.** The producer copied the payload,
   called `MemoryBarrier()` and stored `write_pos` with a plain store. On x86 that
   happens to work, but it is not a publication protocol: it gives no interlocked
   release semantics a compiler must honour, and the Rust side read the positions
   with plain loads. *Fixed*: C++ publishes `write_pos`, `read_pos`, the dropped
   counter, the heartbeat and the producer pid through
   `InterlockedExchange64`/`InterlockedCompareExchange64`; Rust reads them with
   `AtomicU64::load(Acquire)` and stores its read position with `Release`.
2. **Two live producers could wipe each other.** `Create()` unconditionally
   `memset` the mapping, so a second dedicated server (or a restart racing the old
   one) zeroed a live ring under its consumer and the numbering restarted.
   *Fixed*: `Create()` refuses to attach when another producer's heartbeat is
   younger than 5 s (`Conflicted()`), refuses an incompatible version, and only
   then initialises. The extension logs the refusal and keeps running without a
   ring instead of corrupting the other server.
3. **The consumer could advance past the producer.** The command ring trusted a
   record length; a corrupt length moved `read_pos` beyond `write_pos`, after which
   the queue looked permanently full or re-emitted stale commands. *Fixed*: the
   extension validates `total <= write_pos - read_pos` and `total <= capacity`
   before advancing and resyncs on a corrupt length; the Rust producer validates
   capacity before writing and resyncs a position that disagrees by more than one
   buffer.
4. **Stale ring after a producer exit.** Nothing told the consumer the producer
   had gone; frozen counters looked like a quiet server, and a restarted extension
   resumed numbering while the detector still held the old sessions. *Fixed*:
   `L4acShm::Shutdown()` zeroes heartbeat and pid on unload; the reader treats
   `pid == 0` or a heartbeat older than 5 s as stale, closes every session,
   resyncs and flags `stale` in `/api/feed`.
5. **A consumer restart replayed stale records** because it inherited `read_pos`.
   *Fixed*: attach always starts at `write_pos`, then publishes its own position.
6. **Payload cap disagreed** (writer 65,536-byte payload vs decoder 65,536-byte
   record), so a legal record looked corrupt. *Fixed*: both sides use
   `ipc::MAX_PAYLOAD`; `ipc_layout.rs` asserts the writer's `0x10000u` guard and
   `ipc::MAX_PAYLOAD == 0x10000`.
7. **A capacity field that lied.** The reader trusted the header capacity and
   sliced that many bytes. *Fixed*: the capacity is validated against the real
   mapping length and the mapping is re-opened with it; a mismatch is reported
   instead of read out of bounds.
8. **Dropped events were invisible.** *Fixed*: `dropped` (with `corrupt`, `stale`)
   is part of `/api/feed`'s server block.
9. **Ring geometry was undocumented.** The version stays 1 (the layout did not
   change), the reader rejects a different version with an explicit message, and
   `l4ac_shm.h` documents that a layout change must bump `l4ac_shm_VERSION` on both
   sides.
10. **The pop-window guard rejected every pending window** (found during the live
    listen-server run, see E2). `Poll` treated the unsigned `r - w` underflow of the
    normal case `w > r` as "reader ahead of writer", dropped the window and set
    `read_pos = write_pos`, so no command ever reached the engine while
    `--send-cmd` reported delivery. *Fixed*: one `available = w - r` comparison
    against the capacity, which keeps the wrapped-header detection and no longer
    discards healthy windows.

**Residual risk.** Records are 8-byte aligned inside the mapping and MSVC x86
keeps that, but the writer does not assert it. The release build is x86 only (see
`configs.toml`) and `Interlocked*` gives full barriers there; a 64-bit port would have
to re-check the alignment. Both points are noted in the header comment rather than
silently assumed.

---

## E. Test report

Everything below was executed on this machine on 2026-12-01. Nothing is claimed
that was not run.

| command | result |
| --- | --- |
| `cargo test --workspace` | **63 passed, 0 failed** — 54 lib tests, `ipc_layout` 4, `session_isolation` 5 |
| `cargo run -p xtask -- test` (project workflow) | exit code 0: 63 tests + `replay regression: 4 passed, 0 failed` |
| `cargo run -p xtask -- build --force` | web (131 modules) → rust release → `l4ac_mm.dll` 264 KiB → dist assembled + architecture doc |
| `cargo run -p xtask -- build --cpp-only --force` | `l4ac_mm.dll` ok, MSVC x86, no warnings |
| `pnpm check` (web) | `svelte-check found 0 errors and 0 warnings` |
| `l4ac --replay-dir tests/replay` | `4 passed, 0 failed (6 alerts across 4 cases)` |
| full capture replay (`--replay session-2026-11-29-cheat.jsonl`) | 46,413 events, 790 alerts, 1 damaged recorder line skipped and reported |
| daemon smoke test (`--port 8099`) | `/api/health` 200 `ok`, `/api/feed` 200 (with `corrupt`/`stale`), `/api/config` 200, `/` 200 embedded UI |
| config API (`POST /api/config`) | `kick_vl=0` rejected with an explanation and the old config intact; `kick_vl=75` + `w.AIM_SNAP=3` persisted to disk and echoed back |

**New tests by area**

* Sessions (unit): reconnect on the same slot starts a new session; the second
  occupant gets no score and no aim baseline; a new SteamID without a disconnect
  replaces the session; an invalid or missing SteamID never merges sessions; bots
  are tracked without a SteamID; begin/end events are reported in order; ending all
  sessions drops every seat; a disabled rule neither scores nor collects state.
* Sessions (integration, `rust/l4ac/tests/session_isolation.rs`): a truncated
  capture line is reported, not hidden; a real reconnect produces two sessions; the
  new occupant does not inherit the old score; a command from the new session earns
  only its own score; an alert names the session that caused it.
* IPC layout (`rust/l4ac/tests/ipc_layout.rs`): `l4ac_shm.h` and the Rust reader
  agree on magic, version, header size, data offset, event-header size, mapping
  name and payload cap; `l4ac_cmd.h` and the Rust producer agree on magic, version,
  header size and record cap; the `L4AC_EV_*` numbers are pinned; every replay case
  passes.
* IPC decoder (unit in `ipc.rs`): record round-trip, wrapped header and payload,
  zero/misaligned lengths, beyond-capacity lengths, NUL-trimmed text, geometry
  validation, window check.
* Replay (unit in `replay.rs`): recorder line parsing, escapes and surrogate pairs,
  trailing garbage rejected, type mapping, determinism, a zero weight disables a
  rule.
* Policy/config: a kicked slot can be kicked again in a new session; validation
  rejects unusable values; a failed write leaves memory untouched; an invalid
  config is rejected before the write; the snapshotted threshold decides for that
  event.
* Two timing-based detector tests were converted to recorded-timestamp input, so
  the suite no longer depends on machine speed.

### E2. Live verification (Steam listen server)

The C++ producer was exercised against a real L4D2 process, not only compiled:
the plugin (`l4ac_mm.dll`) and the detector were installed into the Steam client's
`left4dead2/addons` tree, and the game was started as a listen server
(`-windowed -insecure -console +map c1m1_hotel +sv_lan 1 -tickrate 30`) with the
detector on port 8092. `map tumtara_empty` (an empty community map) is the fast map
for repeat runs; the ring itself has no `changelevel` verb, so use the engine
console for that.

| live check | observed |
| --- | --- |
| attach + counters | `shm created: name=Local\L4AC_Shm_v1 capacity=1048576 pid=<client>`; feed `written`/`events_seen` climb, `corrupt:0` |
| second producer | a dedicated server started next to the client refused the name: `shm REFUSED: ... owned by another live producer (or an incompatible version)` |
| sessions | slot 1 (real player) + 3 bots each got their own session (`s1`..`s4`) in `/api/feed` |
| kick via ring | `--send-cmd "kick 3 L4AC live test"` → `kick slot=3 userid=4 src=engine reason=L4AC live test notice="L4AC-LIVE"`, `PLAYER_DISCONNECT` for slot 3, slot 3 dropped from the feed, other slots kept their sessions |
| producer restart | client killed → `stale:true` within 5 s and every session closed; relaunched client → new `producer_pid`, sessions restarted at `s5`..`s8` (nothing inherited) |
| config, invalid | `POST /api/config kick_vl=0` → `{"ok":false,"error":"kick_vl must be at least 1 ...","kick_vl":60}`; feed still 60 |
| config, valid | `kick_vl=70&notice=L4AC-WEB&notice_reason=1&w.AIM_SNAP=2` → applied without restart (feed `kick_vl:70`), next kick logged `notice="L4AC-WEB"` |

Two defects were found by this run and fixed before delivery:

1. **Ring pop window guard (consumer).** `l4ac_cmd.h::Poll` rejected a pending
   window whenever `r - w > CAP`; for the normal case `w > r` the unsigned
   subtraction underflows and the check is always true, so every command was
   dropped as "corrupt" (`cmd-trace: positions give up w=80 r=72`) while
   `--send-cmd` still reported success. The guard now compares the single
   `available = w - r` against the capacity, which still detects a reader ahead of
   the writer (wrapped/corrupt header) but no longer mistakes every window for one.
2. **False stale detection while the producer is idle.** A server that is loaded
   but not simulating (no players) stops refreshing `producer_heartbeat` only if
   frames stop; the reader now separates "no heartbeat" from "process gone": it
   queries the producer PID (`OpenProcess`/`GetExitCodeProcess`) and, if the
   process is alive but quiet, keeps the sessions and logs
   `producer <pid> is alive but idle` instead of closing every session.

---

## F. Remaining issues

* **Live coverage is a single-process listen server, not a real dedicated
  cluster.** The live run exercised attach, sessions, punish commands, config
  reload, producer restart and a second-producer conflict. It did not exercise a
  remote client over the network, a map change with players connected, or two
  dedicated servers on one machine for an extended period.
* **The reader's recovery paths in `main.rs` are not unit-tested** (they need a
  live mapping): stale-producer close, corrupt-record resync and re-attach on a
  reinitialised header are covered by construction and review, not by a test.
  Moving that loop into the library so it can be fed a fake mapping is the natural
  next step.
* **Missing positive fixtures.** The captures never trigger `TELEPORT`,
  `SPEED_HACK`, `CMD_RATE`, `CMD_BURST`, `CMD_FLOOD`, `CMD_SEQ` or `CONN_FLOOD`,
  and contain no bots. Those rules have unit coverage only; the replay suite
  deliberately does not invent samples. `AIMLOCK` and `AIM_AT_FIRE` do fire on the
  real capture but have no dedicated case yet.
* **`CONN_FLOOD` keeps history per address string and has no `forget`**, so a
  reused address (NAT, loopback spectating) carries connection history across
  players. It is keyed before a slot exists, which is why it is left as is; it is
  the one rule that outlives a session by design.
* **The capture format has no checksum** — the damaged line in the recordings was
  the old recorder dying mid-write. New reader and replay both report damaged lines
  and continue; a per-line length prefix would need a format version bump.
* `kick_vl` is now validated (`0` and absurd values rejected before they are
  written). A guard rail, not a policy change — the default is still 60.
* The WebUI shows `corrupt`/`stale`/`session` in the API but the Svelte dashboard
  does not render them yet; kept out to avoid a layout change without a design
  pass.

---

## G. Git summary

Branch `master`, based on `2d8d167` ("Update README.md"). 24 modified files
(1,907 insertions, 831 deletions) plus new `rust/l4ac/src/{clock,ipc,lib,replay}.rs`,
`rust/l4ac/tests/` (2 files), `tests/` (replay suite, slice tool, README) and
`docs/reports/`.

Suggested commit message:

```
harden sessions, shared-memory IPC and add replay regression

Player history was keyed by engine slot, so a reconnect inherited the previous
occupant's aim baselines, command windows and violation level, and the punish
bookkeeping suppressed a new player on a recycled slot. Sessions now have an
explicit identity allocated by the detector, every rule drops its per-slot state
when a session ends, and alerts/punish records name the session they belong to.

The shared memory rings published write_pos with a bare barrier, allowed a
second producer to memset a live mapping, trusted record lengths on the consumer
side and never told the consumer that the producer had exited. Both rings now use
interlocked publication, bounded record reads, capacity cross-checks, explicit
shutdown markers and stale-producer detection; dropped and corrupt records are
counted and surfaced through the API.

Rules no longer read the wall clock: events carry a monotonic timestamp that the
replay feeds from the recording, so replays are deterministic. A regression suite
(tests/replay plus --replay-dir, wired into `xtask test`) locks four windows taken
from the two real 2026-11-29 captures, and the IPC layout is pinned by tests
against both headers.

Config edits are validated and persisted before they take effect, weights and the
kick threshold are snapshotted per event, a rejected write can no longer
desynchronise memory from disk, and disabling a rule clears its buffered state.
```

PR summary:

* Scope: session identity, IPC publication/robustness, replay determinism and
  regression cases, config apply/validation. No rule, threshold or VL policy
  changes; replay file format unchanged; IPC wire layout unchanged (version 1).
* Verification: 63 Rust tests, C++ extension build, Svelte type-check/build, four
  replay cases, full-capture replay (46k events), WebUI smoke test, config API
  round-trip.
* Risk: the C++ changes need one run on a real server before release; see §F for
  the fixture gaps.

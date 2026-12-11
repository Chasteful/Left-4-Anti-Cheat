# Replay regression corpus

`capture/` holds recorded server sessions that every `cargo test -p l4ac` run
feeds back through the detector. They are committed on purpose: whoever adds or
changes a detection rule gets a fixed set of real sessions to check against,
without needing a server or a game client.

| file | session | what it exercises |
| --- | --- | --- |
| `capture/legit.jsonl` | regular play, no cheat | must stay quiet; its single `AIM_ML_SUSPECTED` alert is a known false positive of the ported RNN model |
| `capture/plain_aimbot.jsonl` | aimbot with synthetic mouse input | rotation, aimbot and statistics rules |
| `capture/silent_aimbot.jsonl` | aimbot without mouse input | silent-aim family |

The expected per-rule alert counts are pinned in
`rust/l4ac/tests/ipc_layout.rs` (`EXPECTED`). If a change intentionally alters
what the detector finds, update that table in the same commit and say why. A
mismatch means a rule now behaves differently on a real session -- that is the
whole point of the corpus.

The raw files were cut while the recorder was still writing, so each ended with
one partial event; that trailing fragment was trimmed when the corpus was first
committed, so every line here is valid JSONL.

## Format

One JSON event per line, in ring order:

```json
{"t":123456,"seq":42,"type":"USERCMD","slot":1,"tick":1234,"ts":123456,"text":"..."}
```

`l4ac --record path\to\session.jsonl` writes this format while attached to a
live server; `--no-record` disables recording.

## Adding a recording

1. Drop the `.jsonl` under `capture/` (keep a name that says what it is).
2. Run `cargo test -p l4ac --test ipc_layout replay_analysis_is_deterministic`.
3. Update `EXPECTED` in `rust/l4ac/tests/ipc_layout.rs` with the counts the
   failure reports, and mention the new session in the commit message.

`l4ac.exe --analyze path\to\recording.jsonl` prints the alert list and writes
`manifest.txt` next to the file (git-ignored); `cargo run -p xtask -- test`
refreshes those manifests for the whole corpus.

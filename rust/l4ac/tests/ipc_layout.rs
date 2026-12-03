//! The shared-memory protocol is defined twice: once in C++ (the extension) and
//! once in Rust (the daemon). Both sides are checked in, so a silent drift is a
//! real risk: bump one constant and the ring quietly stops being readable.
//!
//! These tests read the C++ headers and the Rust module and refuse to pass if
//! the numbers disagree. They do not need a compiler or a server, so they run
//! in the normal `cargo test` pass.

use std::path::PathBuf;

const SHM_H: &str = include_str!("../../../ext/l4ac_mm/src/l4ac_shm.h");
const CMD_H: &str = include_str!("../../../ext/l4ac_mm/src/l4ac_cmd.h");

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is rust/l4ac; the workspace root is two levels up.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("rust/l4ac lives two levels below the repo root")
        .to_path_buf()
}

#[test]
fn shm_header_agrees_with_the_rust_side() {
    // Magic names the protocol; if it changes the two sides cannot attach.
    assert!(
        SHM_H.contains("l4ac_shm_MAGIC = 0x3143414Du"),
        "C++ magic\n{SHM_H}"
    );
    assert!(
        SHM_H.contains("l4ac_shm_VERSION = 1"),
        "C++ version\n{SHM_H}"
    );
    assert!(
        SHM_H.contains("l4ac_shm_DATA_OFFSET = 4096"),
        "ring data must start at 4096"
    );
    assert!(
        SHM_H.contains("sizeof(L4acEvHeader) == 32"),
        "record header size"
    );
    assert!(SHM_H.contains("Local\\\\L4AC_Shm_v1"), "mapping name");
    // The writer drops a payload above 0x10000; the decoder must agree or a
    // legal record would be refused as corrupt.
    assert!(SHM_H.contains("payload_len > 0x10000u"), "payload cap");

    // The Rust decoder's view of the same layout.
    assert_eq!(l4ac::ipc::EV_HEADER, 32);
    assert_eq!(l4ac::ipc::SHM_MAGIC, 0x3143_414D);
    assert_eq!(l4ac::ipc::DATA_OFFSET, 4096);
    assert_eq!(l4ac::ipc::MAX_PAYLOAD, 0x10000);
}

#[test]
fn command_header_agrees_with_the_rust_side() {
    assert!(CMD_H.contains("l4ac_cmd_MAGIC    0x31434D43u"));
    assert!(CMD_H.contains("l4ac_cmd_VERSION  1u"));
    assert!(CMD_H.contains("l4ac_cmd_HDR      64u"));
    assert!(CMD_H.contains("l4ac_cmd_MAX_REC  1024u"));
    assert!(CMD_H.contains("Local\\\\L4AC_Cmd_v1"));
    assert_eq!(l4ac::cmd::HEADER, 64);
    assert_eq!(l4ac::cmd::MAX_REC, 1024);
}

/// The event type numbers are shared by three languages of code (engine log,
/// Rust detector, replay recorder); a renumbering would silently disable rules.
#[test]
fn event_type_numbers_are_pinned() {
    let expected = [
        ("L4AC_EV_HEARTBEAT", 1),
        ("L4AC_EV_CLIENT_COMMAND", 2),
        ("L4AC_EV_LEVEL_INIT", 3),
        ("L4AC_EV_SERVER_ACTIVATE", 4),
        ("L4AC_EV_PLAYER_CONNECT", 5),
        ("L4AC_EV_PLAYER_DISCONNECT", 6),
        ("L4AC_EV_LOG", 7),
        ("L4AC_EV_USERCMD_BATCH", 8),
        ("L4AC_EV_USERCMD", 9),
        ("L4AC_EV_PLAYER_INFO", 10),
        ("L4AC_EV_PLAYER_EYE", 11),
    ];
    for (name, value) in expected {
        let needle = format!("{name} = {value}");
        assert!(SHM_H.contains(&needle), "l4ac_shm.h is missing `{needle}`");
    }
    assert_eq!(l4ac::detector::EV_USERCMD, 9);
    assert_eq!(l4ac::detector::EV_PLAYER_EYE, 11);
}

/// The replay corpus is local-only: the recordings were cut from real server
/// captures, so they are never committed (`*.jsonl` is ignored). A checkout
/// with no recording has nothing to replay and skips; as soon as one recording
/// is installed the corpus is strict again — a case whose file is missing is
/// still an error, never a pass.
#[test]
fn replay_fixtures_are_present_and_pass() {
    let root = repo_root().join("tests").join("replay");
    if !root.is_dir() || !has_recordings(&root) {
        eprintln!(
            "skipped: no replay recordings under {} (the corpus is local-only; \
             see tests/replay/README.md)",
            root.display()
        );
        return;
    }
    let cases = l4ac::replay::load_cases(&root).expect("load replay cases");
    assert!(
        !cases.is_empty(),
        "recordings exist under {} but no case manifest does",
        root.display()
    );
    let weights = std::collections::HashMap::new();
    let mut failures = Vec::new();
    for case in &cases {
        let result = l4ac::replay::run_case(case, &weights, false)
            .unwrap_or_else(|e| panic!("case {} could not run: {e}", case.name));
        if !result.ok {
            failures.push(format!(
                "{}\n    - {}",
                result.line(),
                result.failures.join("\n    - ")
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "replay regressions:\n{}",
        failures.join("\n")
    );
}

/// True when the local corpus has at least one recording. Case directories are
/// group folders (`aim/`, `movement/`, ...) and case folders; the recordings
/// live next to their manifest, so any `.jsonl` file means "installed".
fn has_recordings(dir: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if has_recordings(&path) {
                return true;
            }
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("jsonl"))
            .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

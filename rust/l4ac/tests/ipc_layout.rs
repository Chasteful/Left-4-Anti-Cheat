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
        ("L4AC_EV_PLAYER_HIT", 12),
    ];
    for (name, value) in expected {
        let needle = format!("{name} = {value}");
        assert!(SHM_H.contains(&needle), "l4ac_shm.h is missing `{needle}`");
    }
    assert_eq!(l4ac::detector::EV_USERCMD, 9);
    assert_eq!(l4ac::detector::EV_PLAYER_EYE, 11);
    assert_eq!(l4ac::detector::EV_PLAYER_HIT, 12);
}

/// The replay corpus under `tests/replay/capture/` is committed: three real
/// recordings whose detection output this test pins. A rule change that alters
/// what the detector finds must be deliberate, so the expected per-rule counts
/// live in [`EXPECTED`] and a mismatch fails the build.
///
/// Update `EXPECTED` only when the new output is intended, and say why in the
/// commit message; `tests/replay/README.md` describes what each recording is.
const EXPECTED: &[(&str, &[(&str, u64)])] = &[
    ("legit.jsonl", &[("AIM_ML_SUSPECTED", 1)]),
    (
        "plain_aimbot.jsonl",
        &[
            ("AIMBOT", 24),
            ("AIM_CONSTANT", 9),
            ("AIM_ML_STRANGE", 1),
            ("AIM_ML_SUSPECTED", 1),
            ("AIM_STATISTICS", 7),
            ("ROTATION", 63),
        ],
    ),
    (
        "silent_aimbot.jsonl",
        &[("AIMBOT", 9), ("AIM_CONSTANT", 2), ("ROTATION", 23)],
    ),
];

#[test]
fn replay_analysis_is_deterministic() {
    let dir = repo_root().join("tests").join("replay").join("capture");
    let mut sessions: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
        })
        .collect();
    sessions.sort();

    let names: Vec<&str> = sessions
        .iter()
        .map(|path| path.file_name().and_then(|n| n.to_str()).unwrap())
        .collect();
    let expected_names: Vec<&str> = EXPECTED.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        names, expected_names,
        "the corpus and EXPECTED disagree; add the recording to EXPECTED or delete the file"
    );

    for (session, (_, rules)) in sessions.iter().zip(EXPECTED) {
        let first = l4ac::replay::analyze(session)
            .unwrap_or_else(|e| panic!("analyze {} failed: {e}", session.display()));
        assert_eq!(
            first.damaged,
            0,
            "{} has damaged lines; a committed recording must be valid JSONL",
            session.display()
        );
        let got: Vec<(String, u64)> = first
            .by_rule()
            .into_iter()
            .map(|(rule, count)| (rule.to_string(), count))
            .collect();
        let want: Vec<(String, u64)> = rules
            .iter()
            .map(|(rule, count)| (rule.to_string(), *count))
            .collect();
        assert_eq!(
            got,
            want,
            "detection output for {} changed; if this is intended, update EXPECTED in \
             rust/l4ac/tests/ipc_layout.rs and say why in the commit message",
            session.display()
        );

        let second = l4ac::replay::analyze(session).unwrap();
        let alert_lines = |analysis: &l4ac::replay::Analysis| -> Vec<String> {
            analysis
                .alerts
                .iter()
                .map(l4ac::replay::Analysis::alert_line)
                .collect()
        };
        assert_eq!(
            alert_lines(&first),
            alert_lines(&second),
            "analysis of {} must be deterministic",
            session.display()
        );
    }
}

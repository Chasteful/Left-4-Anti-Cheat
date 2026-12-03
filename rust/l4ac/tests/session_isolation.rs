//! A Source engine slot is a seat, not a player: the same edict is reused when
//! someone disconnects and someone else joins. Every piece of per-slot state
//! (VL score, aim baseline, command windows, enemy eye snapshot) therefore has
//! to belong to a *session*, and a new session must never inherit the previous
//! occupant's history.
//!
//! The fixture is a 600 event window cut from a real 2026-11-29 capture, around
//! the moment the occupant of slot 1 disconnects and the next connection is
//! given the same seat. It is used as recorded: nothing is hand-written. The
//! capture stays local (real steam ids, `*.jsonl` is ignored), so these tests
//! skip when it is not installed and run strictly when it is.

use std::path::PathBuf;

use l4ac::clock::Stamp;
use l4ac::detector::{Detector, SessionId, SessionPhase};

fn fixture() -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("repo root")
        .to_path_buf();
    root.join("tests").join("fixtures").join("reconnect_session.jsonl")
}

/// Replays the fixture and returns the detector plus the ordered session events.
/// `None` means the local capture is not installed; the caller skips.
fn replay_fixture() -> Option<(
    Detector,
    Vec<(SessionPhase, u32, SessionId)>,
    Vec<l4ac::detector::Alert>,
)> {
    let path = fixture();
    if !path.is_file() {
        eprintln!(
            "skipped: {} is not installed (recordings are local-only; \
             see tests/replay/README.md)",
            path.display()
        );
        return None;
    }
    let capture = l4ac::replay::load_session(&path).expect("load reconnect fixture");
    let mut det = Detector::new(1.0 / 30.0);
    det.disable_grace();
    let mut sessions = Vec::new();
    let mut alerts = Vec::new();
    for ev in &capture.events {
        alerts.extend(det.on_event_at(
            ev.etype,
            ev.slot,
            ev.tick,
            &ev.text,
            Stamp::from_millis(ev.t),
        ));
        for s in det.drain_session_events() {
            sessions.push((s.phase, s.slot, s.session));
        }
    }
    Some((det, sessions, alerts))
}

#[test]
fn a_truncated_capture_line_is_reported_not_hidden() {
    // Recorder killed mid-write: the last physical line has no closing brace.
    // The loader must keep the good records, count the damaged one, and say so,
    // instead of either silently dropping it or refusing the whole capture.
    let dir = std::env::temp_dir().join(format!("l4ac-damaged-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("capture.jsonl");
    std::fs::write(
        &path,
        concat!(
            "{\"t\":1000,\"seq\":1,\"type\":\"PLAYER_INFO\",\"slot\":1,\"tick\":0,\"ts\":1000,\"text\":\"name=a sid=1\"}\n",
            "{\"t\":1016,\"seq\":2,\"type\":\"USERCMD\",\"slot\":1,\"tick\":1,\"ts\":1016,\"text\":\"{\"t\":2000,\n"
        ),
    )
    .expect("write capture");
    let capture = l4ac::replay::load_session(&path).expect("load capture");
    assert_eq!(capture.events.len(), 1);
    assert_eq!(capture.damaged.len(), 1, "damaged: {:?}", capture.damaged);
    assert_eq!(capture.damaged[0].0, 2, "the damaged line number is reported");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_reconnect_on_the_same_slot_starts_a_fresh_session() {
    let Some((det, sessions, _alerts)) = replay_fixture() else {
        return;
    };
    let begins: Vec<_> = sessions
        .iter()
        .filter(|(p, slot, _)| *p == SessionPhase::Begin && *slot == 1)
        .collect();
    assert!(
        begins.len() >= 2,
        "expected a session per connection, got {sessions:?}"
    );
    let first = begins[0].2;
    let last = begins[begins.len() - 1].2;
    assert_ne!(first, last, "the reconnect must be a different session");

    // The End for the first session must come before the Begin of the second.
    let first_end = sessions
        .iter()
        .position(|(p, slot, s)| *p == SessionPhase::End && *slot == 1 && *s == first)
        .expect("first session ends");
    let second_begin = sessions
        .iter()
        .position(|(p, slot, s)| *p == SessionPhase::Begin && *slot == 1 && *s == last)
        .expect("second session begins");
    assert!(first_end < second_begin, "sessions overlap: {sessions:?}");
    assert_eq!(det.active_session(1), Some(last));
}

#[test]
fn the_new_occupant_does_not_inherit_the_old_score() {
    let Some((det, _sessions, alerts)) = replay_fixture() else {
        return;
    };
    // The previous occupant earned VL before disconnecting (movement spoofing
    // in the recorded capture), and the reconnect resets the seat to zero.
    assert!(alerts.iter().any(|a| a.rule == "MOVE_SPOOF" && a.slot == 1));
    assert_eq!(det.score(1), 0, "score leaked across sessions");
}

#[test]
fn a_command_from_the_new_session_only_earns_its_own_score() {
    let Some((mut det, _sessions, _alerts)) = replay_fixture() else {
        return;
    };
    let last_t = 600_000;
    det.on_event_at(
        l4ac::detector::EV_USERCMD,
        1,
        last_t as u32,
        "n=1 t=1 va=0,0,0 mv=900,0,0 b=0 i=0 w=0 sub=0 md=0,0",
        Stamp::from_millis(last_t),
    );
    assert_eq!(
        det.score(1),
        1,
        "one spoofing command must be worth one VL, not a carried-over score"
    );
}

#[test]
fn the_alert_carries_the_session_that_caused_it() {
    let Some((_det, sessions, alerts)) = replay_fixture() else {
        return;
    };
    let ids: Vec<SessionId> = sessions
        .iter()
        .filter(|(p, slot, _)| *p == SessionPhase::Begin && *slot == 1)
        .map(|(_, _, s)| *s)
        .collect();
    for alert in &alerts {
        assert_ne!(alert.session, SessionId(0), "alert without a session: {alert:?}");
        assert!(
            ids.contains(&alert.session),
            "alert session {:?} was never announced (announced: {ids:?})",
            alert.session
        );
    }
}

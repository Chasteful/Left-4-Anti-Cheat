//! JSONL session recorder.
//!
//! The recorder used to live inside the daemon and defaulted to
//! `session.jsonl` next to the exe. It is now an explicit opt-in that both the
//! CLI (`--record PATH`) and the WebUI (`POST /api/record`) drive through
//! [`RecordCtl`].
//!
//! The line shape is the one every committed capture uses:
//!
//! ```text
//! {"t":<ms>,"seq":<n>,"type":"USERCMD","slot":N,"tick":N,"ts":N,"text":"…"}
//! ```
//!
//! `replay::load_session` reads these files, and old recordings stay readable:
//! the parser ignores `seq`, so a recorder-side counter is enough.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Control handle shared by the reader thread and the HTTP API.
pub struct RecordCtl {
    inner: Mutex<Option<Recorder>>,
}

struct Recorder {
    out: BufWriter<File>,
    path: PathBuf,
    events: u64,
}

/// Snapshot returned by `GET /api/record` and `POST /api/record`.
#[derive(Debug, Clone)]
pub struct RecordStatus {
    pub recording: bool,
    pub file: Option<String>,
    pub events: u64,
}

impl RecordCtl {
    pub fn new() -> Arc<RecordCtl> {
        Arc::new(RecordCtl {
            inner: Mutex::new(None),
        })
    }

    /// Starts recording at `path` (append mode, like the old `--record`).
    /// Replaces an already-running recorder.
    pub fn open(&self, path: &Path) -> std::io::Result<()> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let mut guard = self.lock();
        *guard = Some(Recorder {
            out: BufWriter::new(file),
            path: path.to_path_buf(),
            events: 0,
        });
        Ok(())
    }

    /// Stops recording and flushes what is buffered.
    pub fn close(&self) {
        let mut guard = self.lock();
        if let Some(mut rec) = guard.take() {
            let _ = rec.out.flush();
        }
    }

    /// Appends one event. A closed recorder is a no-op, so the reader can call
    /// this unconditionally.
    pub fn write(&self, etype: u16, slot: u32, tick: u32, ts: u64, text: &str) {
        let mut guard = self.lock();
        let Some(rec) = guard.as_mut() else {
            return;
        };
        rec.events += 1;
        let _ = writeln!(
            rec.out,
            "{{\"t\":{},\"seq\":{},\"type\":\"{}\",\"slot\":{},\"tick\":{},\"ts\":{},\"text\":\"{}\"}}",
            ts,
            rec.events,
            event_name(etype),
            slot,
            tick,
            ts,
            json_escape(text)
        );
    }

    pub fn status(&self) -> RecordStatus {
        let guard = self.lock();
        match guard.as_ref() {
            Some(rec) => RecordStatus {
                recording: true,
                file: Some(rec.path.display().to_string()),
                events: rec.events,
            },
            None => RecordStatus {
                recording: false,
                file: None,
                events: 0,
            },
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Recorder>> {
        // A panic while holding the lock must not disable recording for the
        // rest of the process.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Rings the same names `replay` understands.
pub fn event_name(etype: u16) -> &'static str {
    match etype {
        1 => "HEARTBEAT",
        2 => "CLIENT_COMMAND",
        3 => "LEVEL_INIT",
        4 => "SERVER_ACTIVATE",
        5 => "PLAYER_CONNECT",
        6 => "PLAYER_DISCONNECT",
        7 => "LOG",
        8 => "USERCMD_BATCH",
        9 => "USERCMD",
        10 => "PLAYER_INFO",
        11 => "PLAYER_EYE",
        12 => "PLAYER_HIT",
        _ => "UNKNOWN",
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Unique default capture path next to the executable, for `POST /api/record`
/// with no `path` field: `session-YYYYMMDD-HHMMSS.jsonl`.
///
/// If two starts land in the same second, a `-2`, `-3`, ... suffix keeps them
/// from appending into one file.
pub fn default_session_path() -> PathBuf {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let stamp = local_stamp();
    let mut path = dir.join(format!("session-{stamp}.jsonl"));
    let mut n = 2u32;
    while path.exists() {
        path = dir.join(format!("session-{stamp}-{n}.jsonl"));
        n += 1;
    }
    path
}

#[cfg(windows)]
fn local_stamp() -> String {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(st: *mut SystemTime);
    }

    let mut st = SystemTime::default();
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        st.year, st.month, st.day, st.hour, st.minute, st.second
    )
}

#[cfg(not(windows))]
fn local_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_counts_events() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!(
            "l4ac-record-test-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_file(&path);
        let ctl = RecordCtl::new();
        assert!(!ctl.status().recording);
        ctl.open(&path).expect("open recorder");
        ctl.write(9, 1, 42, 1234, "n=1 t=1 va=0,0,0");
        ctl.write(2, 0, 43, 1235, "say \"hi\"");
        let status = ctl.status();
        assert!(status.recording);
        assert_eq!(status.events, 2);
        ctl.close();
        assert!(!ctl.status().recording);
        let text = std::fs::read_to_string(&path).expect("read recording");
        let _ = std::fs::remove_file(&path);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("\"type\":\"USERCMD\""));
        assert!(lines[0].contains("\"seq\":1"));
        assert!(lines[1].contains("\"type\":\"CLIENT_COMMAND\""));
        assert!(lines[1].contains("say \\\"hi\\\""));
    }

    #[test]
    fn closed_writer_is_a_no_op() {
        let ctl = RecordCtl::new();
        ctl.write(9, 1, 1, 1, "ignored");
        assert_eq!(ctl.status().events, 0);
    }
}

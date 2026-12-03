//! L4AC detector: shared memory reader, live policy, HTTP API and CLI.
//!
//! The Windows mapping is opened here; everything that decides whether a record
//! may be trusted lives in `l4ac::ipc` so it can be tested without a server.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use l4ac::clock::Stamp;
use l4ac::cmd::CmdQueue;
use l4ac::detector::{Detector, SessionPhase};
use l4ac::ipc::Ring;
use l4ac::policy::{Config, Policy};
use l4ac::replay;
use l4ac::state::{KickRec, Shared};
use l4ac::web::{self, AppState, PolicyState, WeightsState};

const MAP_NAME: &str = "Local\\L4AC_Shm_v1";

/// The mapping name actually used. `L4AC_SHM_NAME` (matching the extension's
/// override in l4ac_shm.h) lets a test server run beside a live one without
/// either of them touching the other's ring; unset keeps the protocol name.
fn map_name() -> String {
    match std::env::var("L4AC_SHM_NAME") {
        Ok(name) if !name.trim().is_empty() => name,
        _ => MAP_NAME.to_string(),
    }
}

const MAGIC: u32 = 0x3143_414D;
const VERSION: u32 = 1;

const OFF_MAGIC: u64 = 0;
const OFF_VERSION: u64 = 4;
const OFF_CAPACITY: u64 = 12;
const OFF_WRITE_POS: u64 = 16;
const OFF_READ_POS: u64 = 24;
const OFF_WRITTEN: u64 = 32;
const OFF_DROPPED: u64 = 40;
const OFF_PRODUCER_HB: u64 = 48;
const OFF_CONSUMER_HB: u64 = 56;
const OFF_PRODUCER_PID: u64 = 64;
const OFF_SERVER_TICK: u64 = 72;
const OFF_TICK_INTERVAL: u64 = 76;
const OFF_MAX_CLIENTS: u64 = 80;
const OFF_PLAYER_COUNT: u64 = 84;
const OFF_MAP_NAME: u64 = 92;

const FILE_MAP_ALL_ACCESS: u32 = 0xF001F;

/// A producer that has not heartbeated for this long is considered gone.
const STALE_AFTER_MS: u64 = 5000;

#[link(name = "kernel32")]
extern "system" {
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> *mut std::ffi::c_void;
    fn MapViewOfFile(
        mapping: *mut std::ffi::c_void,
        access: u32,
        high: u32,
        low: u32,
        len: usize,
    ) -> *mut u8;
    fn UnmapViewOfFile(base: *const std::ffi::c_void) -> i32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    fn GetTickCount64() -> u64;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
    fn GetExitCodeProcess(process: *mut std::ffi::c_void, code: *mut u32) -> i32;
    fn GetLastError() -> u32;
}

/// `PROCESS_QUERY_LIMITED_INFORMATION`.
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
/// `STILL_ACTIVE`: GetExitCodeProcess reports this for running processes.
const STILL_ACTIVE: u32 = 259;

/// Does the pid still name a running process?
///
/// The heartbeat alone cannot tell a dead producer from a live one that has
/// nothing to do -- a dedicated server with no players legitimately stops
/// ticking, and its GameFrame heartbeat with it. Asking the OS keeps that
/// idle server from being reported as gone (and from having its sessions
/// wiped the moment it wakes up), while a crashed producer is detected at
/// once instead of after a timeout.
fn producer_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // Access denied still means the process exists; anything else
            // means it is gone.
            return GetLastError() == 5; // ERROR_ACCESS_DENIED
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// The producer's mapping, opened at exactly the size its header advertises.
///
/// Re-mapping with `capacity + 4096` bytes after reading the capacity means a
/// header that lies about its size (or a truncated section) fails to open
/// instead of turning into an out-of-bounds slice.
struct Mapping {
    handle: *mut std::ffi::c_void,
    base: *mut u8,
    len: usize,
    capacity: u64,
    _name: Vec<u16>,
}

impl Mapping {
    unsafe fn open(name: &str) -> Result<Mapping, String> {
        let w = wide(name);
        let handle = OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, w.as_ptr());
        if handle.is_null() {
            return Err(format!("{name} not created yet"));
        }
        let view = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, 0);
        if view.is_null() {
            CloseHandle(handle);
            return Err("MapViewOfFile failed".to_string());
        }
        let magic = read_u32(view, OFF_MAGIC);
        let version = read_u32(view, OFF_VERSION);
        if magic != MAGIC {
            UnmapViewOfFile(view as *const std::ffi::c_void);
            CloseHandle(handle);
            return Err("mapping is not initialised yet".to_string());
        }
        if version != VERSION {
            UnmapViewOfFile(view as *const std::ffi::c_void);
            CloseHandle(handle);
            return Err(format!(
                "unsupported IPC version {version} (this build speaks {VERSION}); \
                 update the extension or the detector so both match"
            ));
        }
        let capacity = u64::from(read_u32(view, OFF_CAPACITY));
        let ring = match Ring::new(capacity) {
            Some(ring) => ring,
            None => {
                UnmapViewOfFile(view as *const std::ffi::c_void);
                CloseHandle(handle);
                return Err(format!("producer advertises an implausible capacity {capacity}"));
            }
        };
        UnmapViewOfFile(view as *const std::ffi::c_void);

        let len = ring.mapping_len();
        let base = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, len);
        if base.is_null() {
            CloseHandle(handle);
            return Err("mapping is smaller than its header claims".to_string());
        }
        Ok(Mapping { handle, base, len, capacity, _name: w })
    }

    fn load_u32(&self, off: u64) -> u32 {
        debug_assert!((off as usize + 4) <= self.len);
        unsafe { (&*(self.base.add(off as usize) as *const AtomicU32)).load(Ordering::Acquire) }
    }

    fn load_u64(&self, off: u64) -> u64 {
        debug_assert!((off as usize + 8) <= self.len);
        unsafe { (&*(self.base.add(off as usize) as *const AtomicU64)).load(Ordering::Acquire) }
    }

    fn store_u64(&self, off: u64, value: u64) {
        unsafe { (&*(self.base.add(off as usize) as *const AtomicU64)).store(value, Ordering::Release) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.base as *const std::ffi::c_void);
            CloseHandle(self.handle);
        }
    }
}

unsafe fn read_u32(base: *const u8, off: u64) -> u32 {
    std::ptr::read_volatile(base.add(off as usize) as *const u32)
}

/// Atomic header reads used from the drain loop: the producer publishes with a
/// release store, so an acquire load is what makes the record body visible.
unsafe fn read_u32_raw(base: *const u8, off: u64) -> u32 {
    (&*(base.add(off as usize) as *const AtomicU32)).load(Ordering::Acquire)
}

unsafe fn read_u64_raw(base: *const u8, off: u64) -> u64 {
    (&*(base.add(off as usize) as *const AtomicU64)).load(Ordering::Acquire)
}

unsafe fn store_u64_raw(base: *mut u8, off: u64, value: u64) {
    (&*(base.add(off as usize) as *const AtomicU64)).store(value, Ordering::Release)
}

fn cstr_raw(base: *const u8, len: usize, off: u64, max: usize) -> String {
    let start = off as usize;
    let end = (start + max).min(len);
    if start >= end {
        return String::new();
    }
    let bytes = unsafe { std::slice::from_raw_parts(base.add(start), end - start) };
    let cut = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..cut]).into_owned()
}

fn event_name(etype: u16) -> &'static str {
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

/// Sequential consumer of the producer's ring.
struct Reader {
    det: Detector,
    weights_gen: u64,
    /// Violation level at which a flag becomes a kick, snapshotted together with
    /// the weight generation so one event is judged by one config revision.
    kick_vl: u32,
    mapping: Option<Mapping>,
    read_pos: u64,
    producer_pid: u32,
    stale: bool,
    /// The producer is alive but has stopped heartbeating (no frames to run).
    idle: bool,
    events_seen: u64,
    corrupt: u64,
    last_attach: Instant,
    last_status: Instant,
    last_heartbeat: Instant,
}

impl Reader {
    fn new(kick_vl: u32) -> Reader {
        Reader {
            det: Detector::new(1.0 / 30.0),
            weights_gen: 0,
            kick_vl,
            mapping: None,
            read_pos: 0,
            producer_pid: 0,
            stale: false,
            idle: false,
            events_seen: 0,
            corrupt: 0,
            last_attach: Instant::now() - Duration::from_secs(60),
            last_status: Instant::now(),
            last_heartbeat: Instant::now(),
        }
    }

    fn run(
        mut self,
        shared: AppState,
        policy_state: PolicyState,
        recorder: Option<Arc<Mutex<BufWriter<File>>>>,
        weights: WeightsState,
    ) {
        loop {
            self.step(&shared, &policy_state, &recorder, &weights);
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn attach(&mut self) {
        if self.last_attach.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.last_attach = Instant::now();
        let name = map_name();
        match unsafe { Mapping::open(&name) } {
            Ok(m) => {
                self.read_pos = m.load_u64(OFF_WRITE_POS);
                m.store_u64(OFF_READ_POS, self.read_pos);
                self.producer_pid = m.load_u32(OFF_PRODUCER_PID);
                self.stale = false;
                println!(
                    "[l4ac] attached to {name} (pid {}, capacity {} bytes)",
                    self.producer_pid, m.capacity
                );
                self.mapping = Some(m);
            }
            Err(e) => eprintln!("[l4ac] waiting for producer: {e}"),
        }
    }

    fn step(
        &mut self,
        shared: &AppState,
        policy_state: &PolicyState,
        recorder: &Option<Arc<Mutex<BufWriter<File>>>>,
        weights: &WeightsState,
    ) {
        if self.mapping.is_none() {
            self.attach();
            return;
        }

        let (gen, table) = match weights.lock() {
            Ok(g) => (g.0, g.1.clone()),
            Err(_) => (0, HashMap::new()),
        };
        if gen != self.weights_gen {
            self.det.apply_weights(&table);
            self.weights_gen = gen;
            // Weights and the kick threshold are read as one snapshot; the writer
            // bumps the generation on every config change, so both follow it.
            if let Ok(p) = policy_state.lock() {
                self.kick_vl = p.cfg.kick_vl;
            }
        }

        // Snapshot every header field from a raw base pointer: no borrow of
        // `self.mapping` is held across the drain loop, so session bookkeeping
        // can take `&mut self` while records still get decoded.
        let (capacity, magic, version, pid, heartbeat, base_ptr, map_len) = {
            let m = self.mapping.as_ref().expect("mapping checked above");
            (
                m.capacity,
                m.load_u32(OFF_MAGIC),
                m.load_u32(OFF_VERSION),
                m.load_u32(OFF_PRODUCER_PID),
                m.load_u64(OFF_PRODUCER_HB),
                m.base,
                m.len,
            )
        };
        if magic != MAGIC || version != VERSION {
            eprintln!("[l4ac] producer reinitialised the mapping; reattaching");
            self.mapping = None;
            return;
        }

        let now_ms = unsafe { GetTickCount64() };
        // A quiet heartbeat alone does not mean the producer is gone: a
        // dedicated server with no players stops simulating, and its 1 Hz
        // GameFrame heartbeat stops with it. Only the shutdown marker or a
        // pid that no longer names a running process counts as stale.
        let beat_quiet = heartbeat != 0 && now_ms.saturating_sub(heartbeat) > STALE_AFTER_MS;
        let is_stale = pid == 0 || !producer_alive(pid);
        let newly_quiet = beat_quiet && !self.idle;

        if pid != self.producer_pid || (is_stale && !self.stale) {
            // Whatever the detector remembers belongs to a server that is gone
            // or was replaced; the next event starts a clean slate.
            self.det.end_all_sessions();
            self.apply_sessions(shared, policy_state);
            self.read_pos = unsafe { read_u64_raw(base_ptr, OFF_WRITE_POS) };
            unsafe { store_u64_raw(base_ptr, OFF_READ_POS, self.read_pos) };
            if pid != self.producer_pid {
                println!("[l4ac] producer changed: pid {pid} replaced {}", self.producer_pid);
            }
            if is_stale {
                println!("[l4ac] producer {pid} is gone; sessions closed");
            }
        }
        if newly_quiet && !is_stale {
            println!(
                "[l4ac] producer {pid} is alive but idle (no heartbeat for {} ms); keeping sessions",
                now_ms.saturating_sub(heartbeat)
            );
        }
        if !beat_quiet && self.idle {
            println!("[l4ac] producer {pid} is simulating again");
        }
        self.idle = beat_quiet;
        self.producer_pid = pid;
        self.stale = is_stale;

        let write_pos = unsafe { read_u64_raw(base_ptr, OFF_WRITE_POS) };
        let stats = unsafe {
            (
                read_u32_raw(base_ptr, OFF_SERVER_TICK),
                f32::from_bits(read_u32_raw(base_ptr, OFF_TICK_INTERVAL)),
                read_u32_raw(base_ptr, OFF_MAX_CLIENTS),
                read_u32_raw(base_ptr, OFF_PLAYER_COUNT),
                read_u64_raw(base_ptr, OFF_WRITTEN),
                read_u64_raw(base_ptr, OFF_DROPPED),
                cstr_raw(base_ptr, map_len, OFF_MAP_NAME, 64),
            )
        };

        if !self.stale {
            if self.read_pos != write_pos && !l4ac::ipc::window_ok(write_pos, self.read_pos, capacity) {
                self.corrupt += 1;
                eprintln!(
                    "[l4ac] producer position moved backwards or more than one buffer \
                     ({write_pos} vs {}); {capacity} bytes were overwritten, resyncing",
                    self.read_pos
                );
                self.read_pos = write_pos;
                unsafe { store_u64_raw(base_ptr, OFF_READ_POS, self.read_pos) };
            }

            let data = unsafe { std::slice::from_raw_parts(base_ptr, map_len) };
            let ring = Ring::new(capacity).expect("capacity validated on attach");

            while self.read_pos != write_pos {
                let (rec, next) = match ring.read(data, self.read_pos) {
                    Ok(pair) => pair,
                    Err(e) => {
                        // A record we cannot decode means the ring is corrupt at
                        // this position; skipping to write_pos is the only way
                        // to make progress without trusting garbage lengths.
                        self.corrupt += 1;
                        eprintln!("[l4ac] {} (ring position {}); dropping the window", e.describe(), self.read_pos);
                        self.read_pos = write_pos;
                        unsafe { store_u64_raw(base_ptr, OFF_READ_POS, self.read_pos) };
                        break;
                    }
                };
                self.read_pos = next;
                unsafe { store_u64_raw(base_ptr, OFF_READ_POS, next) };

                self.events_seen += 1;
                let text = rec.text();
                let stamp = Stamp::from_millis(rec.timestamp_ms);
                let alerts = self.det.on_event_at(rec.etype, rec.slot, rec.tick, &text, stamp);
                self.apply_sessions(shared, policy_state);

                if let Ok(mut s) = shared.lock() {
                    s.push_event(rec.etype, rec.slot, rec.tick, rec.timestamp_ms, text.clone());
                }
                if rec.etype != 1 {
                    if let Some(file) = recorder {
                        if let Ok(mut out) = file.lock() {
                            let _ = writeln!(
                                out,
                                "{{\"t\":{},\"seq\":{},\"type\":\"{}\",\"slot\":{},\"tick\":{},\"ts\":{},\"text\":\"{}\"}}",
                                rec.timestamp_ms,
                                unsafe { read_u64_raw(base_ptr, OFF_WRITTEN) } + 1,
                                event_name(rec.etype),
                                rec.slot,
                                rec.tick,
                                rec.timestamp_ms,
                                json_escape(&text)
                            );
                        }
                    }
                    println!(
                        "[{}] {} slot={} tick={} ts={} {}",
                        self.events_seen,
                        event_name(rec.etype),
                        rec.slot,
                        rec.tick,
                        rec.timestamp_ms,
                        text
                    );
                }

                if let Ok(mut s) = shared.lock() {
                    match rec.etype {
                        10 => {
                            let name = text_value(&text, "name");
                            let sid = text_number(&text, "sid");
                            s.set_player(rec.slot, name, sid);
                        }
                        6 => s.remove_player(rec.slot),
                        _ => {}
                    }
                    s.set_vl(rec.slot, self.det.score(rec.slot));
                }

                if rec.etype == 6 {
                    if let Ok(mut p) = policy_state.lock() {
                        p.forget(rec.slot);
                    }
                }

                self.punish(shared, policy_state, &alerts, now_ms);
            }
        }

        if let Ok(mut s) = shared.lock() {
            s.info.map = stats.6.clone();
            s.info.tick = stats.0;
            s.info.interval = stats.1;
            s.info.max_clients = stats.2;
            s.info.players = stats.3;
            s.info.written = stats.4;
            s.info.dropped = stats.5;
            s.info.events_seen = self.events_seen;
            s.info.producer_pid = pid;
            s.info.corrupt = self.corrupt;
            s.info.stale = self.stale;
        }

        if self.last_status.elapsed() >= Duration::from_secs(1) {
            self.last_status = Instant::now();
            println!(
                "[l4ac] status: map={} tick={} players={} events={} written={} dropped={} corrupt={} stale={}",
                stats.6, stats.0, stats.3, self.events_seen, stats.4, stats.5, self.corrupt, self.stale
            );
        }

        if self.last_heartbeat.elapsed() >= Duration::from_millis(500) {
            self.last_heartbeat = Instant::now();
            if let Some(m) = self.mapping.as_ref() {
                m.store_u64(OFF_CONSUMER_HB, unsafe { GetTickCount64() });
            }
        }
    }

    fn apply_sessions(&mut self, shared: &AppState, policy_state: &PolicyState) {
        let events = self.det.drain_session_events();
        if events.is_empty() {
            return;
        }
        if let Ok(mut s) = shared.lock() {
            for ev in &events {
                match ev.phase {
                    SessionPhase::Begin => s.begin_session(ev.slot, ev.session.0),
                    SessionPhase::End => s.end_session(ev.slot, ev.session.0),
                }
            }
        }
        if let Ok(mut p) = policy_state.lock() {
            for ev in &events {
                if matches!(ev.phase, SessionPhase::End) {
                    p.forget(ev.slot);
                }
            }
        }
    }

    fn punish(
        &mut self,
        shared: &AppState,
        policy_state: &PolicyState,
        alerts: &[l4ac::detector::Alert],
        now_ms: u64,
    ) {
        if alerts.is_empty() {
            return;
        }
        for alert in alerts {
            if let Ok(mut s) = shared.lock() {
                s.push_alert(alert.rule, alert.slot, alert.score, alert.detail.clone(), now_ms);
            }
            println!(
                "[ALERT] rule={} slot={} score={} detail={}",
                alert.rule, alert.slot, alert.score, alert.detail
            );
        }

        let mut kicks = Vec::new();
        if let Ok(mut p) = policy_state.lock() {
            let players = match shared.lock() {
                Ok(s) => s.players.clone(),
                Err(_) => return,
            };
            kicks = p.on_alerts_with(alerts, &players, self.kick_vl);
        }
        if !kicks.is_empty() {
            if let Ok(mut s) = shared.lock() {
                for k in kicks {
                    s.push_kick(KickRec {
                        ts: now_ms,
                        slot: k.slot,
                        name: k.name,
                        steamid: k.steamid,
                        vl: k.vl,
                        check: k.check,
                        reason: k.reason,
                    });
                }
            }
        }
    }
}

fn text_value(text: &str, key: &str) -> String {
    for field in text.split_whitespace() {
        if let Some(v) = field.strip_prefix(key).and_then(|r| r.strip_prefix('=')) {
            return v.to_string();
        }
    }
    String::new()
}

fn text_number(text: &str, key: &str) -> u64 {
    text_value(text, key).parse().unwrap_or(0)
}

fn replay_session(path: &str, kick_vl: u32, pace: bool, weights: &HashMap<String, u32>) {
    let capture = match replay::load_session(Path::new(path)) {
        Ok(capture) => capture,
        Err(e) => {
            eprintln!("replay: {e}");
            std::process::exit(2);
        }
    };
    for (line, error) in &capture.damaged {
        eprintln!("replay: {path}:{line}: damaged record skipped ({error})");
    }
    let events = &capture.events;
    let mut det = Detector::new(1.0 / 30.0);
    if !weights.is_empty() {
        det.apply_weights(weights);
    }
    det.disable_grace();

    let first_t = events.first().map(|e| e.t).unwrap_or(0);
    let started = Instant::now();
    let mut alerts = 0u64;

    for (idx, ev) in events.iter().enumerate() {
        if pace {
            let target = Duration::from_millis(ev.t.saturating_sub(first_t));
            let elapsed = started.elapsed();
            if target > elapsed {
                thread::sleep(target - elapsed);
            }
        }
        for alert in det.on_event_at(ev.etype, ev.slot, ev.tick, &ev.text, Stamp::from_millis(ev.t)) {
            alerts += 1;
            println!(
                "[{alerts}] ALERT @{idx} rule={} slot={} score={} detail={}",
                alert.rule, alert.slot, alert.score, alert.detail
            );
            if alert.score >= kick_vl {
                println!("  -> score {} crosses kick_vl={} (a live server punishes here)", alert.score, kick_vl);
            }
        }
    }

    println!(
        "replay: {} events, {} alerts ({} damaged line(s) skipped)",
        events.len(),
        alerts,
        capture.damaged.len()
    );
    for (slot, vl) in det.scores() {
        println!("  slot {slot}: vl={vl}");
    }
}

/// Runs every replay case under `root` and reports a regression summary.
fn replay_dir(root: &str, weights: &HashMap<String, u32>, grace: bool) -> bool {
    let cases = match replay::load_cases(Path::new(root)) {
        Ok(cases) => cases,
        Err(e) => {
            eprintln!("replay regression: {e}");
            return false;
        }
    };
    if cases.is_empty() {
        eprintln!("replay regression: no cases under {root} (each case needs a manifest.json)");
        return false;
    }

    let mut failed = 0usize;
    let mut alerts = 0u64;
    for case in &cases {
        match replay::run_case(case, weights, grace) {
            Ok(result) => {
                alerts += result.alert_count;
                println!("{}", result.line());
                for failure in &result.failures {
                    println!("     - {failure}");
                }
                if !result.ok {
                    failed += 1;
                }
            }
            Err(e) => {
                println!("FAIL {}/{}: {e}", case.category, case.name);
                failed += 1;
            }
        }
    }
    println!(
        "replay regression: {} passed, {} failed ({} alerts across {} cases)",
        cases.len() - failed,
        failed,
        alerts,
        cases.len()
    );
    failed == 0
}

fn default_config_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("configs.toml")))
        .unwrap_or_else(|| PathBuf::from("configs.toml"))
}

fn main() {
    let mut port: u16 = 8090;
    let mut web_root: Option<PathBuf> = None;
    let mut config_arg: Option<PathBuf> = None;
    let mut record_path: Option<PathBuf> = None;
    let mut replay_file: Option<String> = None;
    let mut replay_root: Option<String> = None;
    let mut send_cmd: Option<String> = None;
    let mut want_record = true;
    let mut pace = false;

    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|v| v.parse().ok()) {
                    port = v;
                }
            }
            "--web-root" => {
                i += 1;
                web_root = args.get(i).map(PathBuf::from);
            }
            "--config" => {
                i += 1;
                config_arg = args.get(i).map(PathBuf::from);
            }
            "--record" => {
                i += 1;
                record_path = args.get(i).map(PathBuf::from);
            }
            "--replay" => {
                i += 1;
                replay_file = args.get(i).cloned();
            }
            "--replay-dir" => {
                i += 1;
                replay_root = args.get(i).cloned();
            }
            "--no-record" => want_record = false,
            "--pace" => pace = true,
            "--send-cmd" => {
                i += 1;
                send_cmd = args.get(i).cloned();
            }
            other => eprintln!("l4ac: ignoring unknown argument {other}"),
        }
        i += 1;
    }

    if let Some(text) = send_cmd {
        let queue = match CmdQueue::create() {
            Some(queue) => queue,
            None => {
                eprintln!("send-cmd: cannot open {}. Try running with the same rights as the game server.", l4ac::cmd::command_name());
                std::process::exit(2);
            }
        };
        if !queue.push(&text) {
            eprintln!("send-cmd: queue is full, command dropped");
            std::process::exit(2);
        }
        // wait for the extension to consume it; a short timeout keeps `--send-cmd`
        // usable in scripts even when the server is not running
        let deadline = Instant::now() + Duration::from_secs(6);
        while queue.pending() > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        let left = queue.pending();
        if left > 0 {
            eprintln!("send-cmd: extension did not consume the command ({left} pending)");
            std::process::exit(1);
        }
        println!("send-cmd: delivered {text:?}");
        return;
    }

    let config_path = config_arg.clone().unwrap_or_else(default_config_path);
    let config = Config::load(&config_path);
    if !config_path.exists() {
        if let Err(e) = config.save(&config_path) {
            eprintln!("config: cannot write defaults to {}: {e}", config_path.display());
        }
    }

    if let Some(root) = replay_root {
        // Cases are hermetic: defaults plus the manifest's own `weights`, never
        // the host's live config, so a UI edit cannot turn a passing case red.
        let ok = replay_dir(&root, &HashMap::new(), false);
        std::process::exit(if ok { 0 } else { 1 });
    }

    if let Some(file) = replay_file {
        println!(
            "replay: kick_vl={} weights={} file={}",
            config.kick_vl,
            config.weights.len(),
            file
        );
        replay_session(&file, config.kick_vl, pace, &config.weights);
        return;
    }

    let weights_state: WeightsState = Arc::new(Mutex::new((1u64, config.weights.clone())));
    let queue = CmdQueue::create();
    if queue.is_none() {
        eprintln!("[l4ac] command queue not available; punishments will not reach the server");
    }

    let policy = Arc::new(Mutex::new(Policy::new(config, queue)));
    let policy_state: PolicyState = policy.clone();
    let web_root_arg: Option<String> = web_root.as_ref().map(|p| p.to_string_lossy().into_owned());
    let web_root = web::find_web_root(web_root_arg.as_deref());
    let shared: AppState = Arc::new(Mutex::new(Shared::new()));

    let recorder = if want_record {
        let path = record_path.unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("session.jsonl")))
                .unwrap_or_else(|| PathBuf::from("session.jsonl"))
        });
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(file) => {
                println!("[l4ac] recording events to {}", path.display());
                Some(Arc::new(Mutex::new(BufWriter::new(file))))
            }
            Err(e) => {
                eprintln!("[l4ac] cannot record to {}: {e}", path.display());
                None
            }
        }
    } else {
        None
    };

    {
        let shared = shared.clone();
        let policy_state = policy_state.clone();
        let weights_state = weights_state.clone();
        let recorder = recorder.clone();
        let kick_vl = policy_state.lock().map(|p| p.cfg.kick_vl).unwrap_or(60);
        thread::Builder::new()
            .name("shm-reader".to_string())
            .spawn(move || Reader::new(kick_vl).run(shared, policy_state, recorder, weights_state))
            .expect("spawn shm reader");
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .expect("tokio runtime");
    runtime.block_on(async move {
        let app = web::router(shared, web_root, policy_state, weights_state, config_path);
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let listener = tokio::net::TcpListener::bind(addr).await.expect("bind web port");
        println!("[l4ac] web api on http://{addr}");
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("[l4ac] web server stopped: {e}");
        }
    });
}

//! Embeddable live detection server.
//!
//! Both front ends run this module: `l4ac.exe` (a thin CLI wrapper in
//! `main.rs`) and the Tauri GUI, which calls [`start`] in-process instead of
//! spawning a child process.
//!
//! [`start`] binds `127.0.0.1:port` synchronously so a taken port is reported
//! as a `Result::Err` before any thread exists, then owns two threads:
//!
//! * a shared-memory reader polling every 20 ms, and
//! * a tokio runtime serving the WebUI with graceful shutdown.
//!
//! [`Handle::stop`] asks both to exit; [`Handle::wait`] joins them. Dropping the
//! handle only signals (never joins), so a GUI teardown cannot deadlock on a
//! reader thread that is still opening the mapping.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::clock::Stamp;
use crate::cmd::CmdQueue;
use crate::detector::{Detector, SessionPhase};
use crate::ipc::Ring;
use crate::policy::{Config, Policy};
use crate::record::RecordCtl;
use crate::state::{KickRec, Shared};
use crate::web::{self, AppState, PolicyState, WeightsState};

pub const MAP_NAME: &str = "Local\\L4AC_Shm_v1";

/// The mapping name actually used. `L4AC_SHM_NAME` (matching the extension's
/// override in l4ac_shm.h) lets a test server run beside a live one without
/// either of them touching the other's ring; unset keeps the protocol name.
pub fn map_name() -> String {
    match std::env::var("L4AC_SHM_NAME") {
        Ok(name) if !name.trim().is_empty() => name,
        _ => MAP_NAME.to_string(),
    }
}

// ---------------------------------------------------------------- logging ----
//
// The GUI is a `windows_subsystem = "windows"` process: `println!` can fail
// (stdout is NULL) and a failed print may panic, which is not acceptable in a
// daemon thread. Every runtime line goes through these helpers instead. `start`
// points them at `Options.log` (append) or back at stdout when no file is
// configured, which is what the CLI uses.

static LOG: OnceLock<Mutex<Option<File>>> = OnceLock::new();

fn write_stdout(line: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(line.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

fn write_stderr(line: &str) {
    let mut out = std::io::stderr();
    let _ = out.write_all(line.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

fn write_sink(line: &str, stderr: bool) {
    match LOG.get() {
        Some(lock) => {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_mut() {
                Some(file) => {
                    let _ = writeln!(file, "{line}");
                    let _ = file.flush();
                }
                None if stderr => write_stderr(line),
                None => write_stdout(line),
            }
        }
        // Not a server thread (CLI replay/analyze before `start`): keep the old
        // console behaviour.
        None if stderr => write_stderr(line),
        None => write_stdout(line),
    }
}

/// Appends one informational runtime line (status ticks, alerts, policy).
pub fn log_line(msg: &str) {
    write_sink(msg, false);
}

/// Appends one error runtime line (waiting for producer, ring corruption).
pub fn log_err(msg: &str) {
    write_sink(msg, true);
}

fn init_log(path: Option<&Path>) {
    if LOG.get().is_some() {
        return;
    }
    let mut file = None;
    if let Some(path) = path {
        match OpenOptions::new().create(true).append(true).open(path) {
            Ok(f) => file = Some(f),
            Err(e) => write_stderr(&format!(
                "[l4ac] cannot open log {}: {e}",
                path.display()
            )),
        }
    }
    let _ = LOG.set(Mutex::new(file));
}

// -------------------------------------------------------------- public API ---

/// Everything `start` needs. The caller loads and (optionally) saves the
/// policy config; `record` is `Some(path)` to start a recorder immediately.
pub struct Options {
    pub port: u16,
    pub web_root: Option<PathBuf>,
    pub config: Config,
    pub config_path: PathBuf,
    pub record: Option<PathBuf>,
    pub debug: bool,
    pub log: Option<PathBuf>,
}

/// Owns the reader and web-server threads.
pub struct Handle {
    port: u16,
    stop: Arc<AtomicBool>,
    reader: Mutex<Option<JoinHandle<()>>>,
    server: Mutex<Option<JoinHandle<()>>>,
}

impl Handle {
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Requests shutdown. Safe to call any number of times, from any thread.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Blocks until both threads have ended. Call [`Handle::stop`] first (or
    /// drop the handle, which signals without joining).
    pub fn wait(self) {
        // Server first: if it exited on its own (bind/adopt failure), the
        // reader must not keep the process alive forever.
        if let Ok(mut slot) = self.server.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
        self.stop();
        if let Ok(mut slot) = self.reader.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // Signal only: joining here would let a GUI shutdown deadlock on the
        // reader thread.
        self.stop();
    }
}

/// Starts the live detector and web API.
///
/// The bind happens synchronously, before the runtime thread is spawned, so a
/// port conflict is a clean `Err` instead of a panic on a background thread.
pub fn start(opts: Options) -> Result<Handle, String> {
    let Options {
        port,
        web_root,
        mut config,
        config_path,
        record,
        debug,
        log,
    } = opts;

    init_log(log.as_deref());
    // `Options.debug` is the CLI `--debug` flag: force the feed on for this run
    // without rewriting the config file.
    if debug {
        config.debug = true;
    }

    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let std_listener = std::net::TcpListener::bind(addr)
        .map_err(|e| format!("cannot bind {addr}: {e}"))?;
    std_listener
        .set_nonblocking(true)
        .map_err(|e| format!("cannot set non-blocking on {addr}: {e}"))?;
    let bound_port = std_listener
        .local_addr()
        .map(|a| a.port())
        .unwrap_or(port);

    let weights_state: WeightsState =
        Arc::new(Mutex::new((1u64, config.weights.clone(), config.debug)));
    let queue = CmdQueue::create();
    if queue.is_none() {
        log_err("[l4ac] command queue not available; punishments will not reach the server");
    }
    let policy = Arc::new(Mutex::new(Policy::new(config, queue)));
    let policy_state: PolicyState = policy.clone();

    let web_root_arg: Option<String> = web_root
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    let web_root = web::find_web_root(web_root_arg.as_deref());
    let shared: AppState = Arc::new(Mutex::new(Shared::new()));

    let record_ctl = RecordCtl::new();
    if let Some(path) = record {
        match record_ctl.open(&path) {
            Ok(()) => log_line(&format!(
                "[l4ac] recording events to {}",
                path.display()
            )),
            Err(e) => log_err(&format!(
                "[l4ac] cannot record to {}: {e}",
                path.display()
            )),
        }
    }

    let stop = Arc::new(AtomicBool::new(false));

    // ---- reader thread ----
    let reader_shared = shared.clone();
    let reader_policy = policy_state.clone();
    let reader_weights = weights_state.clone();
    let reader_record = record_ctl.clone();
    let reader_stop = stop.clone();
    let kick_vl = policy_state
        .lock()
        .map(|p| p.cfg.kick_vl)
        .unwrap_or(60);
    let reader = thread::Builder::new()
        .name("shm-reader".to_string())
        .spawn(move || {
            Reader::new(kick_vl).run(
                reader_shared,
                reader_policy,
                reader_record,
                reader_weights,
                reader_stop,
            )
        })
        .map_err(|e| format!("cannot spawn shm reader: {e}"))?;

    // ---- web server thread ----
    let server_stop = stop.clone();
    let server = thread::Builder::new()
        .name("web-server".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .worker_threads(2)
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => {
                    log_err(&format!("[l4ac] cannot build tokio runtime: {e}"));
                    return;
                }
            };
            runtime.block_on(async move {
                let listener = match tokio::net::TcpListener::from_std(std_listener) {
                    Ok(listener) => listener,
                    Err(e) => {
                        log_err(&format!("[l4ac] cannot adopt listener: {e}"));
                        return;
                    }
                };
                let app = web::router(
                    shared,
                    web_root,
                    policy_state,
                    weights_state,
                    config_path,
                    record_ctl,
                );
                log_line(&format!(
                    "[l4ac] web api on http://127.0.0.1:{bound_port}"
                ));
                let shutdown = async move {
                    while !server_stop.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                };
                if let Err(e) = axum::serve(listener, app)
                    .with_graceful_shutdown(shutdown)
                    .await
                {
                    log_err(&format!("[l4ac] web server stopped: {e}"));
                }
            });
        });

    let server = match server {
        Ok(handle) => handle,
        Err(e) => {
            stop.store(true, Ordering::SeqCst);
            let _ = reader.join();
            return Err(format!("cannot spawn web server: {e}"));
        }
    };

    Ok(Handle {
        port: bound_port,
        stop,
        reader: Mutex::new(Some(reader)),
        server: Mutex::new(Some(server)),
    })
}

// ------------------------------------------------------------ shared memory --
//
// Mirror of `ext/l4ac_mm/src/l4ac_shm.h`. The header layout is validated by
// rust/l4ac/tests/ipc_layout.rs.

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
    ) -> *mut std::ffi::c_void;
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
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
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
        let magic = read_u32(view as *const u8, OFF_MAGIC);
        let version = read_u32(view as *const u8, OFF_VERSION);
        if magic != MAGIC {
            UnmapViewOfFile(view);
            CloseHandle(handle);
            return Err("mapping is not initialised yet".to_string());
        }
        if version != VERSION {
            UnmapViewOfFile(view);
            CloseHandle(handle);
            return Err(format!(
                "unsupported IPC version {version} (this build speaks {VERSION}); \
                 update the extension or the detector so both match"
            ));
        }
        let capacity = u64::from(read_u32(view as *const u8, OFF_CAPACITY));
        let ring = match Ring::new(capacity) {
            Some(ring) => ring,
            None => {
                UnmapViewOfFile(view);
                CloseHandle(handle);
                return Err(format!(
                    "producer advertises an implausible capacity {capacity}"
                ));
            }
        };
        UnmapViewOfFile(view);

        let len = ring.mapping_len();
        let base = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, len);
        if base.is_null() {
            CloseHandle(handle);
            return Err("mapping is smaller than its header claims".to_string());
        }
        Ok(Mapping {
            handle,
            base: base as *mut u8,
            len,
            capacity,
            _name: w,
        })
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
        unsafe {
            (&*(self.base.add(off as usize) as *const AtomicU64)).store(value, Ordering::Release)
        }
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

// ----------------------------------------------------------------- reader ----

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
    /// Throttles the "waiting for producer" line: the attach retry runs twice a
    /// second, and a GUI log must not grow by two lines per second forever.
    last_waiting: Option<Instant>,
    last_status: Instant,
    last_heartbeat: Instant,
    /// last time the debug cards were handed to the WebUI; publishing is
    /// throttled so a 30 Hz intake does not rebuild a JSON blob per record
    last_debug_publish: u64,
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
            last_waiting: None,
            last_status: Instant::now(),
            last_heartbeat: Instant::now(),
            last_debug_publish: 0,
        }
    }

    fn run(
        mut self,
        shared: AppState,
        policy_state: PolicyState,
        record: Arc<RecordCtl>,
        weights: WeightsState,
        stop: Arc<AtomicBool>,
    ) {
        while !stop.load(Ordering::SeqCst) {
            self.step(&shared, &policy_state, &record, &weights);
            thread::sleep(Duration::from_millis(20));
        }
        if let Ok(mut s) = shared.lock() {
            s.info.stale = true;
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
                log_line(&format!(
                    "[l4ac] attached to {name} (pid {}, capacity {} bytes)",
                    self.producer_pid, m.capacity
                ));
                self.mapping = Some(m);
            }
            Err(e) => {
                let repeat = self
                    .last_waiting
                    .map(|t| t.elapsed() >= Duration::from_secs(30))
                    .unwrap_or(true);
                if repeat {
                    self.last_waiting = Some(Instant::now());
                    log_err(&format!("[l4ac] waiting for producer: {e}"));
                }
            }
        }
    }

    fn step(
        &mut self,
        shared: &AppState,
        policy_state: &PolicyState,
        record: &Arc<RecordCtl>,
        weights: &WeightsState,
    ) {
        if self.mapping.is_none() {
            self.attach();
            return;
        }

        let (gen, table, debug) = match weights.lock() {
            Ok(g) => (g.0, g.1.clone(), g.2),
            Err(_) => (0, HashMap::new(), false),
        };
        if gen != self.weights_gen {
            self.det.apply_weights(&table);
            self.det.set_debug(debug);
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
            log_err("[l4ac] producer reinitialised the mapping; reattaching");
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
                log_line(&format!(
                    "[l4ac] producer changed: pid {pid} replaced {}",
                    self.producer_pid
                ));
            }
            if is_stale {
                log_line(&format!("[l4ac] producer {pid} is gone; sessions closed"));
            }
        }
        if newly_quiet && !is_stale {
            log_line(&format!(
                "[l4ac] producer {pid} is alive but idle (no heartbeat for {} ms); keeping sessions",
                now_ms.saturating_sub(heartbeat)
            ));
        }
        if !beat_quiet && self.idle {
            log_line(&format!("[l4ac] producer {pid} is simulating again"));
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
            if self.read_pos != write_pos
                && !crate::ipc::window_ok(write_pos, self.read_pos, capacity)
            {
                self.corrupt += 1;
                log_err(&format!(
                    "[l4ac] producer position moved backwards or more than one buffer \
                     ({write_pos} vs {}); {capacity} bytes were overwritten, resyncing",
                    self.read_pos
                ));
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
                        log_err(&format!(
                            "[l4ac] {} (ring position {}); dropping the window",
                            e.describe(),
                            self.read_pos
                        ));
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
                let alerts = self
                    .det
                    .on_event_at(rec.etype, rec.slot, rec.tick, &text, stamp);
                // Judge this event's flags BEFORE the session bookkeeping runs:
                // a disconnect tears the session down and forgets the `kicked`
                // marker, so punishing afterwards re-kicked the same player.
                self.punish(shared, policy_state, &alerts, now_ms);
                self.apply_sessions(shared, policy_state);

                if let Ok(mut s) = shared.lock() {
                    s.push_event(
                        rec.etype,
                        rec.slot,
                        rec.tick,
                        rec.timestamp_ms,
                        text.clone(),
                    );
                }
                // Debug mode: the cards are the state itself, not a stream of
                // records, so they are republished a few times a second (always
                // on a hit, which is when the interesting numbers change).
                if self.det.is_debug() {
                    let due = now_ms.saturating_sub(self.last_debug_publish) >= 400;
                    if due || !alerts.is_empty() {
                        self.last_debug_publish = now_ms;
                        let cards = self.det.publish_debug();
                        if let Ok(mut s) = shared.lock() {
                            s.set_debug(true, cards);
                        }
                    }
                }
                // No per-event trace here: the live WebUI log and the opt-in
                // recording already carry the events, and a per-event line in
                // the console log file turns a busy server into a 100 MB+ log.
                if rec.etype != 1 {
                    record.write(
                        rec.etype,
                        rec.slot,
                        rec.tick,
                        rec.timestamp_ms,
                        &text,
                    );
                }

                if let Ok(mut s) = shared.lock() {
                    apply_player_meta(&mut s, rec.etype, rec.slot, &text);
                    s.set_vl(rec.slot, self.det.score(rec.slot));
                }

                if rec.etype == 6 {
                    if let Ok(mut p) = policy_state.lock() {
                        p.forget(rec.slot);
                    }
                }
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

        // One status line every 30 s: enough to tell "attached and idle" from
        // "attached but stalled" without writing a line per second all day.
        if self.last_status.elapsed() >= Duration::from_secs(30) {
            self.last_status = Instant::now();
            log_line(&format!(
                "[l4ac] status: map={} tick={} players={} events={} written={} dropped={} corrupt={} stale={}",
                stats.6, stats.0, stats.3, self.events_seen, stats.4, stats.5, self.corrupt, self.stale
            ));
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
        alerts: &[crate::detector::Alert],
        now_ms: u64,
    ) {
        if alerts.is_empty() {
            return;
        }
        for alert in alerts {
            if let Ok(mut s) = shared.lock() {
                s.push_alert(
                    alert.rule,
                    alert.slot,
                    alert.score,
                    alert.detail.clone(),
                    alert.breakdown.clone(),
                    now_ms,
                );
            }
            log_line(&format!(
                "[ALERT] rule={} slot={} score={} detail={}",
                alert.rule, alert.slot, alert.score, alert.detail
            ));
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
                        breakdown: k.breakdown,
                    });
                }
            }
        }
    }
}

// --------------------------------------------------------- player metadata ---

fn text_value(text: &str, key: &str) -> String {
    for field in text.split_whitespace() {
        if let Some(v) = field.strip_prefix(key).and_then(|r| r.strip_prefix('=')) {
            return v.to_string();
        }
    }
    String::new()
}

/// Applies one player-meta event (PLAYER_INFO / PLAYER_EYE /
/// PLAYER_DISCONNECT) to the shared player table. Kept separate from the pump
/// so the protocol mapping can be unit tested without shared memory.
pub fn apply_player_meta(s: &mut Shared, etype: u16, slot: u32, text: &str) {
    match etype {
        10 => {
            let name = text_value(text, "name");
            let sid = text_number(text, "sid");
            s.set_player(slot, name, sid);
            // Current collectors say whether the slot is a bot: a survivor bot
            // that takes over from a player who dropped can join while the
            // server hibernates, and hibernation stops the 5 Hz eye snapshot.
            // Sessions from older collectors have no such field.
            if text.contains(" bot=") {
                s.set_player_bot(slot, text_number(text, "bot") != 0);
            }
        }
        6 => s.remove_player(slot),
        // PLAYER_EYE relays the same flag at 5 Hz whenever the server runs.
        11 => s.set_player_bot(slot, text_number(text, "bot") != 0),
        _ => {}
    }
}

fn text_number(text: &str, key: &str) -> u64 {
    text_value(text, key).parse().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(port: u16) -> Options {
        Options {
            port,
            web_root: None,
            config: Config::default(),
            config_path: std::env::temp_dir().join(format!(
                "l4ac-serve-test-{}.toml",
                std::process::id()
            )),
            record: None,
            debug: false,
            log: None,
        }
    }

    /// `start` must report a taken port synchronously, and `stop` + `wait` must
    /// actually end both threads (this is what the GUI shutdown path relies on).
    #[test]
    fn start_reports_a_taken_port_and_stop_wait_joins() {
        let handle = start(options(0)).expect("start on an ephemeral port");
        assert!(handle.port() > 0);

        let err = match start(options(handle.port())) {
            Ok(second) => {
                second.stop();
                second.wait();
                panic!("a second start on port {} should have failed", handle.port());
            }
            Err(e) => e,
        };
        assert!(err.contains("cannot bind"), "{err}");

        handle.stop();
        handle.stop(); // idempotent
        handle.wait();
    }

    #[test]
    fn player_info_marks_a_bot_without_any_eye_event() {
        // The exact case behind the report: the last human quits, the engine
        // puts a survivor bot on a fresh slot and hibernates, so no PLAYER_EYE
        // ever describes that slot.
        let mut s = Shared::new();
        apply_player_meta(&mut s, 10, 5, "name=Nick sid=0 bot=1");
        assert!(s.players.get(&5).is_some_and(|p| p.bot));
        assert_eq!(s.players[&5].name, "Nick");
    }

    #[test]
    fn player_info_from_an_old_collector_keeps_the_eye_flag() {
        let mut s = Shared::new();
        apply_player_meta(&mut s, 11, 2, "eye=1,2,3 va=0,0,0 bot=1");
        apply_player_meta(&mut s, 10, 2, "name=Coach sid=0");
        assert!(s.players[&2].bot);
    }

    #[test]
    fn player_info_with_bot_zero_clears_the_flag() {
        let mut s = Shared::new();
        apply_player_meta(&mut s, 11, 3, "eye=1,2,3 va=0,0,0 bot=1");
        apply_player_meta(&mut s, 10, 3, "name=Ellis sid=76561198000000000 bot=0");
        assert!(!s.players[&3].bot);
        assert_eq!(s.players[&3].steamid, 76561198000000000);
    }

    #[test]
    fn disconnect_drops_the_row() {
        let mut s = Shared::new();
        apply_player_meta(&mut s, 10, 1, "name=Bill sid=1 bot=0");
        apply_player_meta(&mut s, 6, 1, "");
        assert!(s.players.is_empty());
    }
}

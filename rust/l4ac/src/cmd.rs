//! Reverse command channel: the detection process writes, the C++ extension reads.
//!
//! Mirror of `ext/l4ac_mm/src/l4ac_cmd.h`. A ring of length-prefixed ASCII
//! command lines in a page-file mapping; no network, no RCON password, nothing
//! that depends on the server's UDP stack (which is unreliable on this box).
//!
//! Grammar understood by the extension:
//!   notice <text>              set the generic kick message
//!   kick <slot> <reason...>    kick one player
//!   ban <steamid> <reason...>  blacklist + kick if online
//!   unban <steamid>            remove from the blacklist
//!   reload                     re-read bans.txt
//!   ping                       liveness probe
//!
//! Two processes write this ring in normal operation: the detection daemon and
//! `l4ac --send-cmd`. They serialise with a spin lock in `reserved[0]` (offset
//! 24) of the header, which the wire format already reserved; the record layout
//! and the version are unchanged, so an extension built before this change still
//! reads the same bytes (it only misses the mutual exclusion between writers,
//! hence both sides are expected to be rebuilt together).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileMappingW(
        file: *mut c_void,
        attrs: *const c_void,
        protect: u32,
        max_hi: u32,
        max_lo: u32,
        name: *const u16,
    ) -> *mut c_void;
    fn MapViewOfFile(
        mapping: *mut c_void,
        access: u32,
        off_hi: u32,
        off_lo: u32,
        len: usize,
    ) -> *mut c_void;
    fn UnmapViewOfFile(base: *const c_void) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

pub const CMD_NAME: &str = "Local\\L4AC_Cmd_v1";

/// The ring name actually used. `L4AC_CMD_NAME` (matching the extension's
/// override in l4ac_cmd.h) lets a test daemon run beside a live one; unset keeps
/// the protocol name.
pub fn command_name() -> String {
    match std::env::var("L4AC_CMD_NAME") {
        Ok(name) if !name.trim().is_empty() => name,
        _ => CMD_NAME.to_string(),
    }
}

const MAGIC: u32 = 0x3143_4D43; // 'CMC1'
const VERSION: u32 = 1;
pub const HEADER: usize = 64;
const CAP: usize = 64 * 1024;
const TOTAL: usize = HEADER + CAP;
const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
const INVALID_HANDLE_VALUE: *mut c_void = usize::MAX as *mut c_void;

/// Largest record the reader accepts (`l4ac_cmd_MAX_REC` in the extension).
pub const MAX_REC: usize = 1024;

// header field offsets (see L4acCmdHeader)
const OFF_MAGIC: usize = 0;
const OFF_VERSION: usize = 4;
const OFF_CAPACITY: usize = 8;
const OFF_WRITE: usize = 12;
const OFF_READ: usize = 16;
const OFF_COMMANDS: usize = 20;
/// `reserved[0]`, repurposed as the producer mutex (0 = free, 1 = held).
const OFF_LOCK: usize = 24;

pub struct CmdQueue {
    handle: *mut c_void,
    base: *mut u8,
}

unsafe impl Send for CmdQueue {}

impl CmdQueue {
    /// Creates (or attaches to) the command ring. Safe to call before the
    /// server has started; the extension picks the mapping up on its next boot.
    pub fn create() -> Option<CmdQueue> {
        let mut name: Vec<u16> = command_name().encode_utf16().collect();
        name.push(0);

        unsafe {
            let handle = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                TOTAL as u32,
                name.as_ptr(),
            );
            if handle.is_null() {
                return None;
            }

            let base = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, 0) as *mut u8;
            if base.is_null() {
                CloseHandle(handle);
                return None;
            }

            let q = CmdQueue { handle, base };
            if q.load(OFF_MAGIC) != MAGIC {
                // Fresh mapping: initialise the header once. The name can only
                // exist already if the extension is still attached to an older
                // (compatible) ring, in which case the magic is set too.
                // Magic last: a reader that sees it sees a complete header.
                q.store(OFF_CAPACITY, CAP as u32);
                q.store(OFF_VERSION, VERSION);
                q.store(OFF_WRITE, 0);
                q.store(OFF_READ, 0);
                q.store(OFF_COMMANDS, 0);
                q.store(OFF_LOCK, 0);
                q.store(OFF_MAGIC, MAGIC);
            } else if q.load(OFF_VERSION) != VERSION || q.load(OFF_CAPACITY) as usize != CAP {
                // A foreign or half-written mapping: never push into it.
                UnmapViewOfFile(base as *const c_void);
                CloseHandle(handle);
                return None;
            }
            Some(q)
        }
    }

    fn atom(&self, off: usize) -> &AtomicU32 {
        unsafe { &*(self.base.add(off) as *const AtomicU32) }
    }

    fn load(&self, off: usize) -> u32 {
        self.atom(off).load(Ordering::Acquire)
    }

    fn store(&self, off: usize, v: u32) {
        self.atom(off).store(v, Ordering::Release);
    }

    fn spin_lock(&self) -> bool {
        for _ in 0..100_000 {
            if self
                .atom(OFF_LOCK)
                .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return true;
            }
            std::hint::spin_loop();
        }
        // A dead writer that never released the lock must not wedge commands:
        // steal it after the bounded spin.
        self.atom(OFF_LOCK).store(1, Ordering::Release);
        thread::yield_now();
        true
    }

    fn unlock(&self) {
        self.atom(OFF_LOCK).store(0, Ordering::Release);
    }

    /// Appends one command line. Returns false when the ring is full.
    pub fn push(&self, text: &str) -> bool {
        let bytes = text.as_bytes();
        if bytes.len() > MAX_REC {
            return false;
        }
        let rec = (4 + bytes.len() + 3) & !3usize;

        self.spin_lock();

        let mut w = self.load(OFF_WRITE);
        let r = self.load(OFF_READ);
        eprintln!("[cmd-trace] push before w={w} r={r}");
        // A reader that advanced past our writer (corrupt/stale header) would
        // otherwise look like a permanently full ring.
        let used = w.wrapping_sub(r);
        if used as usize > CAP {
            eprintln!(
                "[l4ac] command ring positions are inconsistent (write {w}, read {r}); \
                 resynchronising the write position"
            );
            w = r;
            self.store(OFF_WRITE, w);
        }
        if (w.wrapping_sub(r) as usize) + rec > CAP {
            self.unlock();
            return false;
        }

        unsafe {
            let data = self.base.add(HEADER);
            let mut pos = (w as usize) % CAP;

            let len = bytes.len() as u32;
            for (i, b) in len.to_le_bytes().iter().enumerate() {
                *data.add((pos + i) % CAP) = *b;
            }
            pos = (pos + 4) % CAP;

            for b in bytes {
                *data.add(pos) = *b;
                pos = (pos + 1) % CAP;
            }
            // zero the padding so a stale byte cannot leak into the next record
            for _ in bytes.len()..rec - 4 {
                *data.add(pos) = 0;
                pos = (pos + 1) % CAP;
            }
        }

        // Publish only after the record body is in place; the extension reads
        // `write_pos` before copying, so the release store is what makes the
        // payload visible to it.
        self.store(OFF_WRITE, w.wrapping_add(rec as u32));
        let commands = self.load(OFF_COMMANDS);
        self.store(OFF_COMMANDS, commands.wrapping_add(1));
        self.unlock();
        eprintln!(
            "[cmd-trace] push after w={} r={}",
            self.load(OFF_WRITE),
            self.load(OFF_READ)
        );
        true
    }

    pub fn pending(&self) -> u32 {
        let w = self.load(OFF_WRITE);
        let r = self.load(OFF_READ);
        let used = w.wrapping_sub(r);
        if used as usize > CAP {
            0
        } else {
            used
        }
    }
}

impl Drop for CmdQueue {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.base as *const c_void);
            CloseHandle(self.handle);
        }
    }
}

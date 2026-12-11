//! Producer side of the L4AC shared-memory event ring.
//!
//! This is a byte-for-byte reimplementation of `Create()`, `Write()` and the
//! heartbeat/shutdown bookkeeping in `ext/l4ac_mm/src/l4ac_shm.h`, which is
//! what `rust/l4ac/src/ipc.rs` attaches to. The mapping is created once and
//! kept for the lifetime of the process so the atomics borrowed out of it
//! stay valid; header fields are accessed through `AtomicU32`/`AtomicU64`
//! views of the naturally aligned mapped bytes (no `Interlocked*` calls and
//! no external crates).

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Name used when neither `--name` nor `L4AC_SHM_NAME` is given.
pub const DEFAULT_NAME: &str = r"Local\L4AC_Shm_v1";
pub const DEFAULT_CAPACITY: u32 = 1 << 20;
pub const MIN_CAPACITY: u32 = 64;
pub const MAX_CAPACITY: u32 = 64 << 20;

pub const SHM_MAGIC: u32 = 0x3143_414D;
pub const SHM_VERSION: u32 = 1;

/// Bytes of shared memory in front of the event ring.
pub const DATA_OFFSET: usize = 4096;
/// `sizeof(L4acShmHeader)` as the C++ producer sees it.
pub const HEADER_SIZE: u32 = 248;
/// `sizeof(L4acEvHeader)`.
pub const EV_HEADER: usize = 32;
pub const MAX_PAYLOAD: usize = 0x10000;
pub const MAP_NAME_MAX: usize = 64;

pub const OFF_MAGIC: usize = 0;
pub const OFF_VERSION: usize = 4;
pub const OFF_HEADER_SIZE: usize = 8;
pub const OFF_CAPACITY: usize = 12;
pub const OFF_WRITE_POS: usize = 16;
pub const OFF_READ_POS: usize = 24;
pub const OFF_EVENTS_WRITTEN: usize = 32;
pub const OFF_EVENTS_DROPPED: usize = 40;
pub const OFF_PRODUCER_HEARTBEAT: usize = 48;
pub const OFF_CONSUMER_HEARTBEAT: usize = 56;
pub const OFF_PRODUCER_PID: usize = 64;
pub const OFF_SERVER_TICK: usize = 72;
pub const OFF_TICK_INTERVAL: usize = 76;
pub const OFF_MAX_CLIENTS: usize = 80;
pub const OFF_PLAYER_COUNT: usize = 84;
pub const OFF_MAP_NAME_LEN: usize = 88;
pub const OFF_MAP_NAME: usize = 92;

type Handle = *mut c_void;

const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_ALL_ACCESS: u32 = 0xF001F;

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileMappingW(
        file: Handle,
        attributes: *const c_void,
        protect: u32,
        max_size_high: u32,
        max_size_low: u32,
        name: *const u16,
    ) -> Handle;
    fn MapViewOfFile(
        mapping: Handle,
        access: u32,
        offset_high: u32,
        offset_low: u32,
        len: usize,
    ) -> *mut u8;
    fn UnmapViewOfFile(base: *const c_void) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetTickCount64() -> u64;
    fn GetCurrentProcessId() -> u32;
    fn GetLastError() -> u32;
}

fn wide(name: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Round `32 + payload_len` up to 8, or `None` if the record cannot ever fit.
pub fn record_total(payload_len: usize, capacity: u32) -> Option<u32> {
    if payload_len > MAX_PAYLOAD {
        return None;
    }
    let total = (EV_HEADER + payload_len + 7) & !7;
    if total > capacity as usize {
        return None;
    }
    Some(total as u32)
}

pub fn validate_capacity(capacity: u32) -> Result<(), String> {
    if !(MIN_CAPACITY..=MAX_CAPACITY).contains(&capacity) || capacity % 8 != 0 {
        return Err(format!(
            "capacity {capacity} must be {MIN_CAPACITY}..={MAX_CAPACITY} and a multiple of 8"
        ));
    }
    Ok(())
}

/// One created shared-memory section plus its mapped view.
pub struct Mapping {
    handle: Handle,
    base: *mut u8,
    len: usize,
    capacity: u32,
    name: String,
}

// The mapped bytes are only touched through the methods below; the producer
// moves the `Arc<Mapping>` into its heartbeat thread, so `Send + Sync` is
// intentional. There is a single producer (this process), matching the C++.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    /// Create the mapping (or open an existing one) and initialise it.
    ///
    /// Mirrors `L4acShm::Create`: refuse an incompatible version or a live
    /// foreign producer, otherwise zero the whole view and publish the header
    /// with `producer_pid` last.
    pub fn create(name: &str, capacity: u32) -> Result<Mapping, String> {
        validate_capacity(capacity)?;
        let total = DATA_OFFSET + capacity as usize;
        let wide_name = wide(name);
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                ptr::null(),
                PAGE_READWRITE,
                (total >> 32) as u32,
                total as u32,
                wide_name.as_ptr(),
            )
        };
        if handle.is_null() {
            let err = unsafe { GetLastError() };
            return Err(format!("CreateFileMappingW({name}) failed (error {err})"));
        }
        let base = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, total) };
        if base.is_null() {
            let err = unsafe { GetLastError() };
            unsafe { CloseHandle(handle) };
            return Err(format!("MapViewOfFile({name}) failed (error {err})"));
        }

        let mapping = Mapping {
            handle,
            base,
            len: total,
            capacity,
            name: name.to_string(),
        };

        let magic = mapping.load_u32(OFF_MAGIC);
        if magic == SHM_MAGIC {
            let version = mapping.load_u32(OFF_VERSION);
            if version != SHM_VERSION {
                return Err(format!(
                    "`{name}` is owned by a producer speaking IPC version {version}, this build speaks {SHM_VERSION}"
                ));
            }
            let owner = mapping.load_u32(OFF_PRODUCER_PID);
            let heartbeat = mapping.load_u64(OFF_PRODUCER_HEARTBEAT);
            let now = unsafe { GetTickCount64() };
            let live = owner != 0
                && owner != unsafe { GetCurrentProcessId() }
                && heartbeat != 0
                && now >= heartbeat
                && now - heartbeat < 5000;
            if live {
                return Err(format!(
                    "another producer is live on {name} (pid {owner}, heartbeat {heartbeat})"
                ));
            }
        }

        mapping.reset();
        Ok(mapping)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn reset(&self) {
        // The consumer decides whether the mapping is alive from
        // producer_pid, so zero everything first and publish that field last.
        unsafe { ptr::write_bytes(self.base, 0, self.len) };
        self.store_u32(OFF_HEADER_SIZE, HEADER_SIZE);
        self.store_u32(OFF_CAPACITY, self.capacity);
        self.store_f32(OFF_TICK_INTERVAL, 1.0 / 30.0);
        self.store_u32(OFF_MAX_CLIENTS, 0);
        self.store_u32(OFF_MAP_NAME_LEN, 0);
        self.store_u32(OFF_MAGIC, SHM_MAGIC);
        self.store_u32(OFF_VERSION, SHM_VERSION);
        self.store_u64(OFF_WRITE_POS, 0);
        self.store_u64(OFF_READ_POS, 0);
        self.store_u64(OFF_EVENTS_WRITTEN, 0);
        self.store_u64(OFF_EVENTS_DROPPED, 0);
        self.store_u64(OFF_CONSUMER_HEARTBEAT, 0);
        self.store_u32(OFF_PRODUCER_PID, unsafe { GetCurrentProcessId() });
    }

    fn u32_ref(&self, offset: usize) -> &AtomicU32 {
        // SAFETY: `offset` is 4-byte aligned, inside the header, and the view
        // lives as long as `self` (and the process).
        unsafe { &*(self.base.add(offset) as *const AtomicU32) }
    }

    fn u64_ref(&self, offset: usize) -> &AtomicU64 {
        // SAFETY: `offset` is 8-byte aligned, inside the header, and the view
        // lives as long as `self` (and the process).
        unsafe { &*(self.base.add(offset) as *const AtomicU64) }
    }

    pub fn load_u32(&self, offset: usize) -> u32 {
        self.u32_ref(offset).load(Ordering::Acquire)
    }

    pub fn store_u32(&self, offset: usize, value: u32) {
        self.u32_ref(offset).store(value, Ordering::Release);
    }

    pub fn load_u64(&self, offset: usize) -> u64 {
        self.u64_ref(offset).load(Ordering::Acquire)
    }

    pub fn store_u64(&self, offset: usize, value: u64) {
        self.u64_ref(offset).store(value, Ordering::Release);
    }

    fn store_f32(&self, offset: usize, value: f32) {
        self.store_u32(offset, value.to_bits());
    }

    pub fn consumer_heartbeat(&self) -> u64 {
        self.load_u64(OFF_CONSUMER_HEARTBEAT)
    }

    /// Mirror of `L4acShm::UpdateServerInfo`.
    pub fn update_server_info(
        &self,
        map: &str,
        server_tick: u32,
        tick_interval: f32,
        max_clients: u32,
        player_count: u32,
    ) {
        self.store_u32(OFF_SERVER_TICK, server_tick);
        self.store_f32(OFF_TICK_INTERVAL, tick_interval);
        // C++ only ever raises max_clients, never resets it to 0 from here.
        if max_clients != 0 {
            self.store_u32(OFF_MAX_CLIENTS, max_clients);
        }
        self.store_u32(OFF_PLAYER_COUNT, player_count);
        if !map.is_empty() {
            let bytes = map.as_bytes();
            let bytes = if bytes.len() >= MAP_NAME_MAX {
                &bytes[..MAP_NAME_MAX - 1]
            } else {
                bytes
            };
            // map_name is a plain byte array in the shared header.
            unsafe {
                ptr::copy_nonoverlapping(bytes.as_ptr(), self.base.add(OFF_MAP_NAME), bytes.len());
                *self.base.add(OFF_MAP_NAME + bytes.len()) = 0;
            }
            self.store_u32(OFF_MAP_NAME_LEN, bytes.len() as u32);
        }
    }

    /// Mirror of `L4acShm::Heartbeat`.
    pub fn heartbeat(&self) {
        self.store_u64(OFF_PRODUCER_HEARTBEAT, unsafe { GetTickCount64() });
    }

    /// Mirror of `L4acShm::Shutdown`: make the mapping look dead first.
    pub fn shutdown(&self) {
        self.store_u64(OFF_PRODUCER_HEARTBEAT, 0);
        self.store_u32(OFF_PRODUCER_PID, 0);
    }

    fn bump_dropped(&self) {
        self.u64_ref(OFF_EVENTS_DROPPED)
            .fetch_add(1, Ordering::Release);
    }

    /// Write one event record, mirroring `L4acShm::Write`.
    ///
    /// Returns `false` (and bumps `events_dropped`) when the payload is too
    /// large or the ring is full; the caller may retry.
    pub fn write(
        &self,
        etype: u16,
        flags: u16,
        tick: u32,
        slot: u32,
        steamid: u64,
        payload: &[u8],
    ) -> bool {
        let Some(total) = record_total(payload.len(), self.capacity) else {
            self.bump_dropped();
            return false;
        };
        let total = total as usize;
        let capacity = self.capacity as u64;

        let write_pos = self.load_u64(OFF_WRITE_POS);
        let mut read_pos = self.load_u64(OFF_READ_POS);
        // The reader rewrites read_pos only when it attaches; a stale or
        // corrupt value must never pin the ring shut.
        if read_pos > write_pos || write_pos - read_pos > capacity {
            read_pos = write_pos;
        }
        if write_pos - read_pos + total as u64 > capacity {
            self.bump_dropped();
            return false;
        }

        let offset = (write_pos % capacity) as usize;
        let mut header = [0u8; EV_HEADER];
        header[0..4].copy_from_slice(&(total as u32).to_le_bytes());
        header[4..6].copy_from_slice(&etype.to_le_bytes());
        header[6..8].copy_from_slice(&flags.to_le_bytes());
        header[8..12].copy_from_slice(&tick.to_le_bytes());
        header[12..16].copy_from_slice(&slot.to_le_bytes());
        header[16..24].copy_from_slice(&steamid.to_le_bytes());
        header[24..32].copy_from_slice(&unsafe { GetTickCount64() }.to_le_bytes());

        // SAFETY: the ring lives behind DATA_OFFSET for exactly `capacity`
        // bytes; this is the only producer, and records above `write_pos` are
        // not yet published to the consumer.
        let ring = unsafe {
            std::slice::from_raw_parts_mut(self.base.add(DATA_OFFSET), self.capacity as usize)
        };
        copy_wrapped(ring, offset, &header);
        copy_wrapped(ring, (offset + EV_HEADER) % ring.len(), payload);

        // Zero the alignment padding, like the C++ producer (it also keeps
        // stale bytes from a wrapped record out of the payload).
        let mut done = EV_HEADER + payload.len();
        while done < total {
            ring[(offset + done) % ring.len()] = 0;
            done += 1;
        }

        self.store_u64(OFF_WRITE_POS, write_pos + total as u64);
        self.u64_ref(OFF_EVENTS_WRITTEN)
            .fetch_add(1, Ordering::Release);
        true
    }
}

fn copy_wrapped(dst: &mut [u8], mut pos: usize, src: &[u8]) {
    let cap = dst.len();
    let mut offset = 0;
    while offset < src.len() {
        let chunk = (src.len() - offset).min(cap - pos);
        dst[pos..pos + chunk].copy_from_slice(&src[offset..offset + chunk]);
        offset += chunk;
        pos = (pos + chunk) % cap;
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        if !self.base.is_null() {
            unsafe { UnmapViewOfFile(self.base as *const c_void) };
            self.base = ptr::null_mut();
        }
        if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.handle) };
            self.handle = ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    // Mirrors of the packed C++ structs, used only to prove the offsets the
    // producer hard-codes really are the layout `sizeof(L4acShmHeader) == 248`
    // implies.
    #[repr(C, packed)]
    #[allow(dead_code)]
    struct L4acShmHeader {
        magic: u32,
        version: u32,
        header_size: u32,
        capacity: u32,
        write_pos: u64,
        read_pos: u64,
        events_written: u64,
        events_dropped: u64,
        producer_heartbeat: u64,
        consumer_heartbeat: u64,
        producer_pid: u32,
        reserved0: u32,
        server_tick: u32,
        tick_interval: f32,
        max_clients: u32,
        player_count: u32,
        map_name_len: u32,
        map_name: [u8; 64],
        reserved1: [u8; 92],
    }

    #[repr(C, packed)]
    #[allow(dead_code)]
    struct L4acEvHeader {
        size: u32,
        etype: u16,
        flags: u16,
        tick: u32,
        slot: u32,
        steamid: u64,
        timestamp_ms: u64,
    }

    #[test]
    fn header_layout_matches_the_cpp_producer() {
        assert_eq!(size_of::<L4acShmHeader>(), 248);
        assert_eq!(HEADER_SIZE as usize, size_of::<L4acShmHeader>());
        assert_eq!(offset_of!(L4acShmHeader, magic), OFF_MAGIC);
        assert_eq!(offset_of!(L4acShmHeader, version), OFF_VERSION);
        assert_eq!(offset_of!(L4acShmHeader, header_size), OFF_HEADER_SIZE);
        assert_eq!(offset_of!(L4acShmHeader, capacity), OFF_CAPACITY);
        assert_eq!(offset_of!(L4acShmHeader, write_pos), OFF_WRITE_POS);
        assert_eq!(offset_of!(L4acShmHeader, read_pos), OFF_READ_POS);
        assert_eq!(offset_of!(L4acShmHeader, events_written), OFF_EVENTS_WRITTEN);
        assert_eq!(offset_of!(L4acShmHeader, events_dropped), OFF_EVENTS_DROPPED);
        assert_eq!(
            offset_of!(L4acShmHeader, producer_heartbeat),
            OFF_PRODUCER_HEARTBEAT
        );
        assert_eq!(
            offset_of!(L4acShmHeader, consumer_heartbeat),
            OFF_CONSUMER_HEARTBEAT
        );
        assert_eq!(offset_of!(L4acShmHeader, producer_pid), OFF_PRODUCER_PID);
        assert_eq!(offset_of!(L4acShmHeader, server_tick), OFF_SERVER_TICK);
        assert_eq!(offset_of!(L4acShmHeader, tick_interval), OFF_TICK_INTERVAL);
        assert_eq!(offset_of!(L4acShmHeader, max_clients), OFF_MAX_CLIENTS);
        assert_eq!(offset_of!(L4acShmHeader, player_count), OFF_PLAYER_COUNT);
        assert_eq!(offset_of!(L4acShmHeader, map_name_len), OFF_MAP_NAME_LEN);
        assert_eq!(offset_of!(L4acShmHeader, map_name), OFF_MAP_NAME);
        assert_eq!(DATA_OFFSET % 8, 0);
    }

    #[test]
    fn event_header_is_32_bytes() {
        assert_eq!(size_of::<L4acEvHeader>(), EV_HEADER);
        assert_eq!(offset_of!(L4acEvHeader, size), 0);
        assert_eq!(offset_of!(L4acEvHeader, etype), 4);
        assert_eq!(offset_of!(L4acEvHeader, flags), 6);
        assert_eq!(offset_of!(L4acEvHeader, tick), 8);
        assert_eq!(offset_of!(L4acEvHeader, slot), 12);
        assert_eq!(offset_of!(L4acEvHeader, steamid), 16);
        assert_eq!(offset_of!(L4acEvHeader, timestamp_ms), 24);
    }

    #[test]
    fn record_size_rounds_up_to_eight_bytes() {
        assert_eq!(record_total(0, DEFAULT_CAPACITY), Some(32));
        assert_eq!(record_total(1, DEFAULT_CAPACITY), Some(40));
        assert_eq!(record_total(8, DEFAULT_CAPACITY), Some(40));
        assert_eq!(record_total(9, DEFAULT_CAPACITY), Some(48));
        assert_eq!(record_total(24, DEFAULT_CAPACITY), Some(56));
        assert_eq!(record_total(25, DEFAULT_CAPACITY), Some(64));
        assert_eq!(record_total(MAX_PAYLOAD, DEFAULT_CAPACITY), Some(32 + 0x10000));
        assert_eq!(record_total(MAX_PAYLOAD + 1, DEFAULT_CAPACITY), None);
        assert_eq!(record_total(0, 24), None);
        assert_eq!(record_total(100, 128), None);
        assert_eq!(record_total(100, 136), Some(136));
    }

    #[test]
    fn capacity_range_is_enforced() {
        assert!(validate_capacity(MIN_CAPACITY).is_ok());
        assert!(validate_capacity(DEFAULT_CAPACITY).is_ok());
        assert!(validate_capacity(MAX_CAPACITY).is_ok());
        assert!(validate_capacity(63).is_err());
        assert!(validate_capacity(MAX_CAPACITY + 8).is_err());
        assert!(validate_capacity(1 << 20 | 4).is_err());
    }

    #[test]
    fn wrapped_copy_splits_at_the_ring_end() {
        let mut buf = [0u8; 8];
        copy_wrapped(&mut buf, 6, &[1, 2, 3, 4]);
        assert_eq!(buf, [3, 4, 0, 0, 0, 0, 1, 2]);

        let mut empty = [0u8; 8];
        copy_wrapped(&mut empty, 6, &[]);
        assert_eq!(empty, [0u8; 8]);
    }
}

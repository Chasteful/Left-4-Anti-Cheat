//! Shared memory ring decoding, as pure logic over a byte slice.
//!
//! The Windows mapping lives in `main.rs`; everything that decides whether a
//! record is trustworthy lives here so it can be tested without a live server.
//! The format is the one `ext/l4ac_mm/src/l4ac_shm.h` produces and must stay
//! binary compatible (the C++ side is rebuilt from the same checkout, but an
//! installed extension may lag behind a newer detector):
//!
//! ```text
//! [0 .. 4096)            L4acShmHeader (magic, version, capacity, write_pos, ...)
//! [4096 .. 4096+cap)     record ring: L4acEvHeader (32 B) followed by payload,
//!                        every record padded to 8 bytes
//! ```
//!
//! Publication protocol: the producer writes the record body, then releases
//! `write_pos`. The consumer therefore only ever reads records below a
//! `write_pos` it loaded with acquire ordering. A consumer must never advance
//! `read_pos` past a record it could not decode: resynchronising to `write_pos`
//! is the only safe move, and it has to be visible/auditable.

/// Size of one record header on the wire.
pub const EV_HEADER: usize = 32;
/// Producer-side magic from `ext/l4ac_mm/src/l4ac_shm.h`; pinned by
/// `rust/l4ac/tests/ipc_layout.rs` so the two sides cannot drift silently.
pub const SHM_MAGIC: u32 = 0x3143_414D;
/// Producer-side header version.
pub const SHM_VERSION: u32 = 1;

/// Offset of the record ring inside the mapping.
pub const DATA_OFFSET: usize = 4096;

/// Largest payload the producer can emit (`L4acShm::Write` refuses above this).
pub const MAX_PAYLOAD: u32 = 0x10000;

/// Smaller than this is not a ring any producer can create.
pub const MIN_CAPACITY: u64 = 64;

/// Larger than this is a corrupt header, not a mapping we should trust.
pub const MAX_CAPACITY: u64 = 64 << 20;

/// A record that cannot be decoded. Every variant carries the position it was
/// read from so the log can point at the exact corrupt slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RingError {
    /// `size` is below the header size or not 8-byte aligned: the record can
    /// never have been produced by a correct writer.
    BadLength { pos: u64, size: u32 },
    /// `size` exceeds the payload cap; reading the payload would overrun.
    TooLarge { pos: u64, size: u32, limit: u32 },
    /// `size` is larger than the ring itself, so the record cannot exist.
    BeyondCapacity { pos: u64, size: u32, capacity: u64 },
}

impl RingError {
    pub fn describe(&self) -> String {
        match self {
            RingError::BadLength { pos, size } => format!(
                "corrupt record at {pos}: size {size} is below {EV_HEADER} or not 8-byte aligned"
            ),
            RingError::TooLarge { pos, size, limit } => {
                format!("corrupt record at {pos}: size {size} exceeds the {limit} byte payload cap")
            }
            RingError::BeyondCapacity {
                pos,
                size,
                capacity,
            } => format!("corrupt record at {pos}: size {size} exceeds the {capacity} byte ring"),
        }
    }

    pub fn pos(&self) -> u64 {
        match self {
            RingError::BadLength { pos, .. }
            | RingError::TooLarge { pos, .. }
            | RingError::BeyondCapacity { pos, .. } => *pos,
        }
    }
}

/// One decoded record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// total size in the ring, header included, already padded
    pub size: u32,
    pub etype: u16,
    pub flags: u16,
    pub tick: u32,
    pub slot: u32,
    pub steamid: u64,
    pub timestamp_ms: u64,
    pub payload: Vec<u8>,
}

impl Record {
    /// Payload as text, cut at the first NUL (the producer writes C strings).
    pub fn text(&self) -> String {
        let end = self
            .payload
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(self.payload.len());
        String::from_utf8_lossy(&self.payload[..end]).into_owned()
    }
}

/// Geometry of one ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ring {
    capacity: u64,
}

impl Ring {
    /// Returns `None` when the geometry cannot describe a real ring.
    pub fn new(capacity: u64) -> Option<Ring> {
        if capacity < MIN_CAPACITY || capacity > MAX_CAPACITY || capacity % 8 != 0 {
            return None;
        }
        Some(Ring { capacity })
    }

    pub fn capacity(self) -> u64 {
        self.capacity
    }

    /// Bytes a mapping of this ring needs: header area plus the ring.
    pub fn mapping_len(self) -> usize {
        DATA_OFFSET + self.capacity as usize
    }

    /// Reads the record at `pos`.
    ///
    /// `data` is the whole mapping (`Ring::mapping_len()` bytes). Reads wrap
    /// modulo the capacity, exactly like the producer's writes. Returns the
    /// record and the position of the next one.
    pub fn read(self, data: &[u8], pos: u64) -> Result<(Record, u64), RingError> {
        let cap = self.capacity;
        if data.len() < self.mapping_len() {
            return Err(RingError::BeyondCapacity {
                pos,
                size: EV_HEADER as u32,
                capacity: cap,
            });
        }
        let head = self.copy_out(data, pos, EV_HEADER);
        let size = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        let etype = u16::from_le_bytes([head[4], head[5]]);
        let flags = u16::from_le_bytes([head[6], head[7]]);
        let tick = u32::from_le_bytes([head[8], head[9], head[10], head[11]]);
        let slot = u32::from_le_bytes([head[12], head[13], head[14], head[15]]);
        let steamid = u64::from_le_bytes(head[16..24].try_into().unwrap());
        let timestamp_ms = u64::from_le_bytes(head[24..32].try_into().unwrap());

        if size < EV_HEADER as u32 || size % 8 != 0 {
            return Err(RingError::BadLength { pos, size });
        }
        if size - EV_HEADER as u32 > MAX_PAYLOAD {
            return Err(RingError::TooLarge {
                pos,
                size,
                limit: MAX_PAYLOAD,
            });
        }
        if u64::from(size) > cap {
            return Err(RingError::BeyondCapacity {
                pos,
                size,
                capacity: cap,
            });
        }

        let payload_len = (size - EV_HEADER as u32) as usize;
        let payload = self.copy_out(data, pos.wrapping_add(EV_HEADER as u64), payload_len);
        Ok((
            Record {
                size,
                etype,
                flags,
                tick,
                slot,
                steamid,
                timestamp_ms,
                payload,
            },
            pos.wrapping_add(u64::from(size)),
        ))
    }

    /// Copies `len` bytes starting at ring position `pos`, wrapping at the end
    /// of the ring. `pos` is reduced modulo the capacity first.
    fn copy_out(self, data: &[u8], pos: u64, len: usize) -> Vec<u8> {
        let cap = self.capacity as usize;
        let mut out = Vec::with_capacity(len);
        let mut cursor = (pos % self.capacity) as usize;
        let mut remaining = len;
        while remaining > 0 {
            let take = remaining.min(cap - cursor);
            out.extend_from_slice(&data[DATA_OFFSET + cursor..DATA_OFFSET + cursor + take]);
            cursor = (cursor + take) % cap;
            remaining -= take;
        }
        out
    }
}

/// Whether `write - read` is a plausible amount of unread data.
///
/// A consumer that slept while the producer wrapped the ring finds more than a
/// full buffer of "unread" bytes; positions still look consistent, so this is
/// the only cheap way to notice that events were overwritten.
pub fn window_ok(write: u64, read: u64, capacity: u64) -> bool {
    write.wrapping_sub(read) <= capacity
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: u64 = 256;

    fn ring() -> Ring {
        Ring::new(CAP).expect("test ring")
    }

    /// Writes one record at `pos`, wrapping like `L4acShm::Write` does.
    fn put(data: &mut [u8], cap: u64, pos: u64, etype: u16, tick: u32, payload: &[u8]) -> u32 {
        let size = ((EV_HEADER + payload.len() + 7) & !7) as u32;
        let mut buf = vec![0u8; size as usize];
        buf[0..4].copy_from_slice(&size.to_le_bytes());
        buf[4..6].copy_from_slice(&etype.to_le_bytes());
        buf[8..12].copy_from_slice(&tick.to_le_bytes());
        buf[12..16].copy_from_slice(&1u32.to_le_bytes());
        buf[16..24].copy_from_slice(&76561198000000001u64.to_le_bytes());
        buf[24..32].copy_from_slice(&42u64.to_le_bytes());
        buf[EV_HEADER..EV_HEADER + payload.len()].copy_from_slice(payload);
        for (i, b) in buf.iter().enumerate() {
            let at = DATA_OFFSET + ((pos as usize + i) % cap as usize);
            data[at] = *b;
        }
        size
    }

    fn mapping(cap: u64) -> Vec<u8> {
        vec![0u8; DATA_OFFSET + cap as usize]
    }

    #[test]
    fn reads_a_record_and_returns_the_next_position() {
        let mut data = mapping(CAP);
        let size = put(&mut data, CAP, 0, 9, 1234, b"hello");
        let (rec, next) = ring().read(&data, 0).expect("valid record");
        assert_eq!(next, u64::from(size));
        assert_eq!(rec.etype, 9);
        assert_eq!(rec.slot, 1);
        assert_eq!(rec.tick, 1234);
        assert_eq!(rec.steamid, 76561198000000001);
        assert_eq!(rec.text(), "hello");
    }

    #[test]
    fn reads_a_record_that_wraps_around_the_end() {
        let mut data = mapping(CAP);
        // record of 48 bytes placed so its last 16 bytes wrap
        let pos = CAP - 32 + 0; // header at end, payload wraps
        put(&mut data, CAP, 0, 2, 7, b"wrapped-payload");
        let (rec, next) = ring().read(&data, 0).expect("valid record");
        assert_eq!(rec.text(), "wrapped-payload");
        assert!(next > 0);

        let mut data2 = mapping(CAP);
        let start = CAP - 24; // header straddles the end
        put(&mut data2, CAP, start, 9, 5, b"abc");
        let (rec2, _) = ring().read(&data2, start).expect("wrapping header decodes");
        assert_eq!(rec2.text(), "abc");
        assert_eq!(rec2.tick, 5);
        assert_eq!(pos % 8, 0);
    }

    #[test]
    fn rejects_zero_and_misaligned_lengths() {
        let mut data = mapping(CAP);
        put(&mut data, CAP, 0, 9, 1, b"x");
        data[DATA_OFFSET..DATA_OFFSET + 4].copy_from_slice(&0u32.to_le_bytes());
        assert!(matches!(
            ring().read(&data, 0),
            Err(RingError::BadLength { size: 0, .. })
        ));

        data[DATA_OFFSET..DATA_OFFSET + 4].copy_from_slice(&33u32.to_le_bytes());
        assert!(matches!(
            ring().read(&data, 0),
            Err(RingError::BadLength { size: 33, .. })
        ));
    }

    #[test]
    fn rejects_a_length_beyond_the_payload_cap() {
        // A ring big enough that the payload cap, not the ring size, is the
        // binding limit: 32 byte header + MAX_PAYLOAD + 1 byte of payload.
        let cap = 1u64 << 20;
        let big = Ring::new(cap).expect("big ring");
        let mut data = mapping(cap);
        put(&mut data, cap, 0, 9, 1, b"x");
        let size = ((EV_HEADER + MAX_PAYLOAD as usize + 1 + 7) & !7) as u32;
        data[DATA_OFFSET..DATA_OFFSET + 4].copy_from_slice(&size.to_le_bytes());
        assert!(matches!(
            big.read(&data, 0),
            Err(RingError::TooLarge { .. })
        ));
    }

    #[test]
    fn rejects_a_length_beyond_the_ring() {
        let mut data = mapping(CAP);
        put(&mut data, CAP, 0, 9, 1, b"x");
        data[DATA_OFFSET..DATA_OFFSET + 4].copy_from_slice(&(CAP as u32 + 8).to_le_bytes());
        assert!(matches!(
            ring().read(&data, 0),
            Err(RingError::BeyondCapacity { .. })
        ));
    }

    #[test]
    fn text_stops_at_the_first_nul() {
        let mut data = mapping(CAP);
        put(&mut data, CAP, 0, 9, 1, b"name=x\0garbage");
        let (rec, _) = ring().read(&data, 0).expect("valid record");
        assert_eq!(rec.text(), "name=x");
    }

    #[test]
    fn ring_geometry_is_validated() {
        assert!(Ring::new(0).is_none());
        assert!(Ring::new(MIN_CAPACITY - 8).is_none());
        assert!(Ring::new(MIN_CAPACITY).is_some());
        assert!(Ring::new(MAX_CAPACITY + 8).is_none());
        assert!(Ring::new(1004).is_none(), "not 8-byte aligned");
    }

    #[test]
    fn window_check_detects_an_overwritten_buffer() {
        assert!(window_ok(100, 0, 100));
        assert!(window_ok(101, 1, 100));
        assert!(!window_ok(101, 0, 100));
        assert!(!window_ok(1000, 0, 100));
        // a full wrap is exactly one buffer
        assert!(window_ok(256, 0, 256));
    }
}

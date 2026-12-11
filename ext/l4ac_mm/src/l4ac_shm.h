// L4AC shared memory ring buffer - producer side (C++ / Windows).
//
// Layout (all little endian, x86):
//
//   offset 0                    L4acShmHeader (padded to l4ac_shm_DATA_OFFSET)
//   offset l4ac_shm_DATA_OFFSET  ring data area, capacity bytes
//
// The ring is single-producer (this DLL, engine thread) / single-consumer
// (the Rust detection process). Records are variable length, 8 byte aligned.
//
//   struct L4acEvHeader {
//       u32 size;        // total record size including this header
//       u16 type;
//       u16 flags;
//       u32 tick;        // engine tick when the event happened
//       u32 slot;        // client slot / player index, 0xFFFFFFFF = n/a
//       u32 pad;
//       u64 steamid;     // 0 = unknown
//       u64 timestamp_ms;
//   };                   // 32 bytes, payload follows immediately
//
// Consumers must never trust `size`: validate it is inside the ring and 8 byte
// aligned before using it.

#ifndef MODERNAC_l4ac_shm_H
#define MODERNAC_l4ac_shm_H

#include <stdint.h>
#include <string.h>
#include <windows.h>

static const uint32_t l4ac_shm_MAGIC = 0x3143414Du; // 'L4AC1'
static const uint32_t l4ac_shm_VERSION = 1;
static const char *l4ac_shm_NAME = "Local\\L4AC_Shm_v1";

// Optional channel override (test isolation, or a second server on the same
// box).  Unset/empty keeps the protocol name above, so existing deployments and
// the detector's default keep talking to each other untouched.
inline const char *L4acShmName()
{
	static char s_name[128] = {0};
	if (s_name[0])
	{
		return s_name;
	}
	char *env = nullptr;
	size_t len = 0;
	const char *name = l4ac_shm_NAME;
	if (_dupenv_s(&env, &len, "L4AC_SHM_NAME") == 0 && env)
	{
		if (env[0])
		{
			_snprintf_s(s_name, sizeof(s_name), _TRUNCATE, "%s", env);
			name = s_name;
		}
		free(env);
	}
	return name;
}

static const uint32_t l4ac_shm_DATA_OFFSET = 4096;         // first byte of ring data
static const uint32_t l4ac_shm_DEFAULT_CAPACITY = 1u << 20; // 1 MiB of records

enum L4acEvType : uint16_t
{
	L4AC_EV_NONE = 0,
	L4AC_EV_HEARTBEAT = 1,
	L4AC_EV_CLIENT_COMMAND = 2,
	L4AC_EV_LEVEL_INIT = 3,
	L4AC_EV_SERVER_ACTIVATE = 4,
	L4AC_EV_PLAYER_CONNECT = 5,
	L4AC_EV_PLAYER_DISCONNECT = 6,
	L4AC_EV_LOG = 7,
	L4AC_EV_USERCMD_BATCH = 8,
	L4AC_EV_USERCMD = 9,
	// identity update for one slot (name + SteamID64), sent when a client is
	// fully in the game; the detector uses it to label everything else
	L4AC_EV_PLAYER_INFO = 10,
	L4AC_EV_PLAYER_EYE = 11, // eye origin + server-side view angles, sampled at 5 Hz
	// server-confirmed damage dealt by one player (player_hurt / infected_hurt).
	// The aim rules use this as the combat gate: MX only starts its rotation
	// model after a confirmed attack, not merely because the fire button is held.
	L4AC_EV_PLAYER_HIT = 12
};

enum L4acEvFlags : uint16_t
{
	L4AC_EVF_CRITICAL = 1,
	L4AC_EVF_TRUNCATED = 2
};

#pragma pack(push, 1)

struct L4acShmHeader
{
	uint32_t magic;
	uint32_t version;
	uint32_t header_size;
	uint32_t capacity;           // ring data capacity in bytes

	uint64_t write_pos;          // monotonic, bytes appended by producer
	uint64_t read_pos;           // monotonic, bytes consumed by consumer
	uint64_t events_written;
	uint64_t events_dropped;

	uint64_t producer_heartbeat; // GetTickCount64() of last frame
	uint64_t consumer_heartbeat; // written by the Rust reader
	uint32_t producer_pid;
	uint32_t reserved0;

	uint32_t server_tick;
	float    tick_interval;
	uint32_t max_clients;
	uint32_t player_count;
	uint32_t map_name_len;
	char     map_name[64];
	char     reserved1[92];      // pad header to 256 bytes
};

struct L4acEvHeader
{
	uint32_t size;
	uint16_t type;
	uint16_t flags;
	uint32_t tick;
	uint32_t slot;
	uint64_t steamid;
	uint64_t timestamp_ms;
};

#pragma pack(pop)

static_assert(sizeof(L4acEvHeader) == 32, "L4acEvHeader must be 32 bytes");
static_assert(sizeof(L4acShmHeader) <= l4ac_shm_DATA_OFFSET, "header must fit before ring data");

enum L4acEvSlot : uint32_t
{
	L4AC_SLOT_NONE = 0xFFFFFFFFu,
	L4AC_SLOT_SERVER = 0xFFFFFFFEu
};

// ---------------------------------------------------------------------------
// atomic header access
//
// The header lives in shared memory, so every cross-process field must be
// accessed atomically. Interlocked* are full barriers on x86, which gives the
// release/acquire pair the publication protocol needs: the record body is
// written first, then `write_pos` is published with an atomic exchange, and the
// Rust reader only loads `write_pos` atomically (a plain store plus
// MemoryBarrier is not a protocol: the reader cannot tell it is looking at a
// half-updated index).
// ---------------------------------------------------------------------------

static inline uint64_t L4acAtomicLoad64(volatile uint64_t *p)
{
	return (uint64_t)InterlockedCompareExchange64((volatile LONG64 *)p, 0, 0);
}

static inline void L4acAtomicStore64(volatile uint64_t *p, uint64_t v)
{
	InterlockedExchange64((volatile LONG64 *)p, (LONG64)v);
}

static inline uint32_t L4acAtomicLoad32(volatile uint32_t *p)
{
	return (uint32_t)InterlockedCompareExchange((volatile LONG *)p, 0, 0);
}

static inline void L4acAtomicStore32(volatile uint32_t *p, uint32_t v)
{
	InterlockedExchange((volatile LONG *)p, (LONG)v);
}

// ---------------------------------------------------------------------------
// producer
// ---------------------------------------------------------------------------

class L4acShm
{
public:
	L4acShm() : m_map(nullptr), m_view(nullptr), m_hdr(nullptr), m_data(nullptr) {}
	~L4acShm() { Close(); }

	bool Create(const char *name = nullptr, uint32_t capacity = l4ac_shm_DEFAULT_CAPACITY)
	{
		Close();
		m_conflict = false;
		if (!name)
		{
			name = L4acShmName();
		}
		_snprintf_s(m_name, sizeof(m_name), _TRUNCATE, "%s", name);

		uint64_t total = (uint64_t)l4ac_shm_DATA_OFFSET + capacity;

		m_map = CreateFileMappingA(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE,
			(DWORD)(total >> 32), (DWORD)(total & 0xFFFFFFFFu), name);
		if (!m_map)
		{
			return false;
		}

		m_view = (uint8_t *)MapViewOfFile(m_map, FILE_MAP_ALL_ACCESS, 0, 0, (SIZE_T)total);
		if (!m_view)
		{
			CloseHandle(m_map);
			m_map = nullptr;
			return false;
		}

		m_hdr = (L4acShmHeader *)m_view;
		m_data = m_view + l4ac_shm_DATA_OFFSET;
		m_capacity = capacity;

		// Two dedicated servers loading this plugin share the object name. If the
		// mapping already carries a live producer (fresh heartbeat from another
		// pid) we must not zero it: that would wipe the other server's ring and
		// freeze its detector. Refuse instead; the caller logs it once.
		if (m_hdr->magic == l4ac_shm_MAGIC)
		{
			if (m_hdr->version != l4ac_shm_VERSION)
			{
				// A newer/older producer owns this name; don't touch its bytes.
				m_conflict = true;
				UnmapViewOfFile(m_view);
				CloseHandle(m_map);
				m_view = nullptr;
				m_map = nullptr;
				m_hdr = nullptr;
				m_data = nullptr;
				return false;
			}
			uint32_t owner = L4acAtomicLoad32(&m_hdr->producer_pid);
			uint64_t hb = L4acAtomicLoad64(&m_hdr->producer_heartbeat);
			uint64_t now = GetTickCount64();
			bool live = owner != 0 && owner != GetCurrentProcessId() && hb != 0 &&
				now >= hb && (now - hb) < 5000;
			if (live)
			{
				m_conflict = true;
				UnmapViewOfFile(m_view);
				CloseHandle(m_map);
				m_view = nullptr;
				m_map = nullptr;
				m_hdr = nullptr;
				m_data = nullptr;
				return false;
			}
		}

		// Nobody is publishing (fresh section, or the previous owner exited):
		// take the name over and start a clean ring.
		memset(m_view, 0, (size_t)total);
		m_hdr->header_size = (uint32_t)sizeof(L4acShmHeader);
		m_hdr->capacity = capacity;
		m_hdr->tick_interval = 1.0f / 30.0f;
		m_hdr->max_clients = 0;
		m_hdr->map_name_len = 0;
		// init everything else (magic/version/positions) before the pid, which is
		// what a reader uses to decide whether this mapping is live
		m_hdr->magic = l4ac_shm_MAGIC;
		m_hdr->version = l4ac_shm_VERSION;
		L4acAtomicStore64(&m_hdr->write_pos, 0);
		L4acAtomicStore64(&m_hdr->read_pos, 0);
		L4acAtomicStore64(&m_hdr->events_written, 0);
		L4acAtomicStore64(&m_hdr->events_dropped, 0);
		L4acAtomicStore32(&m_hdr->producer_pid, GetCurrentProcessId());

		return true;
	}

	// True when another live process owns the shared mapping (see Create).
	bool Conflicted() const { return m_conflict; }

	// The object name this producer actually uses (l4ac_shm_NAME or the
	// L4AC_SHM_NAME override), for logging.
	const char *Name() const { return m_name[0] ? m_name : l4ac_shm_NAME; }

	void Close()
	{
		if (m_view)
		{
			UnmapViewOfFile(m_view);
			m_view = nullptr;
		}
		if (m_map)
		{
			CloseHandle(m_map);
			m_map = nullptr;
		}
		m_hdr = nullptr;
		m_data = nullptr;
	}

	// Marks the mapping as no longer produced by this process, so a detector
	// that is still attached stops treating the last ring contents as live.
	void Shutdown()
	{
		if (!m_hdr)
		{
			return;
		}
		L4acAtomicStore64(&m_hdr->producer_heartbeat, 0);
		L4acAtomicStore32(&m_hdr->producer_pid, 0);
	}

	bool IsOpen() const { return m_hdr != nullptr; }
	void *Data() const { return m_data; }
	uint32_t Capacity() const { return m_capacity; }
	L4acShmHeader *Header() const { return m_hdr; }

	// update the slowly changing server information block
	void UpdateServerInfo(const char *map_name, uint32_t tick, float tick_interval,
		uint32_t max_clients, uint32_t player_count)
	{
		if (!m_hdr)
		{
			return;
		}
		m_hdr->server_tick = tick;
		m_hdr->tick_interval = tick_interval;
		// 0 means "unknown / not yet known" - keep the previous value so a later
		// LevelInit cannot erase the maxclients reported by ServerActivate.
		if (max_clients)
		{
			m_hdr->max_clients = max_clients;
		}
		m_hdr->player_count = player_count;

		if (map_name)
		{
			size_t len = strlen(map_name);
			if (len >= sizeof(m_hdr->map_name))
			{
				len = sizeof(m_hdr->map_name) - 1;
			}
			memcpy(m_hdr->map_name, map_name, len);
			m_hdr->map_name[len] = '\0';
			m_hdr->map_name_len = (uint32_t)len;
		}
	}

	void Heartbeat()
	{
		if (!m_hdr)
		{
			return;
		}
		L4acAtomicStore64(&m_hdr->producer_heartbeat, GetTickCount64());
	}

	// Append one record. Returns false when the consumer is too slow and the
	// record had to be dropped (the caller can then bump a stat).
	bool Write(uint16_t type, uint16_t flags, uint32_t tick, uint32_t slot,
		uint64_t steamid, const void *payload, uint32_t payload_len)
	{
		if (!m_hdr || !m_data)
		{
			return false;
		}

		uint32_t total = (uint32_t)sizeof(L4acEvHeader) + payload_len;
		total = (total + 7u) & ~7u; // 8 byte align

		if (total > m_capacity || payload_len > 0x10000u)
		{
			L4acAtomicStore64(&m_hdr->events_dropped,
				L4acAtomicLoad64(&m_hdr->events_dropped) + 1);
			return false;
		}

		uint64_t write_pos = L4acAtomicLoad64(&m_hdr->write_pos);
		uint64_t read_pos = L4acAtomicLoad64(&m_hdr->read_pos);
		// The consumer owns read_pos. If it is implausible (a restarted or
		// corrupt detector), treat the ring as drained rather than underflowing.
		if (read_pos > write_pos || write_pos - read_pos > m_capacity)
		{
			read_pos = write_pos;
		}
		if (write_pos - read_pos + total > m_capacity)
		{
			L4acAtomicStore64(&m_hdr->events_dropped,
				L4acAtomicLoad64(&m_hdr->events_dropped) + 1);
			return false; // consumer is behind, drop the newest record
		}

		uint32_t offset = (uint32_t)(write_pos % m_capacity);
		uint32_t first = total;
		if (offset + total > m_capacity)
		{
			first = m_capacity - offset;
		}

		L4acEvHeader hdr;
		memset(&hdr, 0, sizeof(hdr));
		hdr.size = total;
		hdr.type = type;
		hdr.flags = flags;
		hdr.tick = tick;
		hdr.slot = slot;
		hdr.steamid = steamid;
		hdr.timestamp_ms = GetTickCount64();

		// header + payload may wrap; copy in at most two pieces
		const uint8_t *src = (const uint8_t *)&hdr;
		uint32_t hdr_len = (uint32_t)sizeof(hdr);
		uint32_t part = (hdr_len < first) ? hdr_len : first;
		memcpy(m_data + offset, src, part);
		if (part < hdr_len)
		{
			memcpy(m_data, src + part, hdr_len - part);
		}

		uint32_t done = hdr_len;
		if (payload_len)
		{
			uint32_t remaining = payload_len;
			const uint8_t *p = (const uint8_t *)payload;
			while (remaining)
			{
				uint32_t pos = (offset + done) % m_capacity;
				uint32_t chunk = m_capacity - pos;
				if (chunk > remaining)
				{
					chunk = remaining;
				}
				memcpy(m_data + pos, p, chunk);
				p += chunk;
				done += chunk;
				remaining -= chunk;
			}
		}

		// zero the 8 byte alignment padding so the reader never sees stale bytes
		// from a previous record as part of the payload text
		while (done < total)
		{
			m_data[(offset + done) % m_capacity] = 0;
			done++;
		}

		// publish: the Interlocked exchange is a full barrier, so the record body
		// above is visible to any reader that loads write_pos after it
		L4acAtomicStore64(&m_hdr->write_pos, write_pos + total);
		L4acAtomicStore64(&m_hdr->events_written,
			L4acAtomicLoad64(&m_hdr->events_written) + 1);
		return true;
	}

private:
	HANDLE m_map;
	uint8_t *m_view;
	L4acShmHeader *m_hdr;
	uint8_t *m_data;
	uint32_t m_capacity = 0;
	bool m_conflict = false;
	char m_name[128] = {0};
};

#endif // MODERNAC_l4ac_shm_H

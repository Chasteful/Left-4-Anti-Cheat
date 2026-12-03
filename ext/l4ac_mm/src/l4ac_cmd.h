// L4AC -- reverse command channel (Rust detection process -> C++ extension).
//
// The detection process owns the politics (what is a violation, when to kick),
// the extension owns the mechanics (talk to the engine).  They meet in a second
// shared-memory ring: the Rust side is the only writer, the extension the only
// reader, and every record is a short ASCII command line.
//
//   Local\L4AC_Cmd_v1
//   [ 64 byte header ][ 64 KiB of records ]
//   record = u32 length, then length bytes of text, padded to 4 bytes
//
// Why a ring and not RCON: the dedicated server's UDP stack is unreliable on
// this box (see HANDOFF 7), while local shared memory always works, needs no
// port, no password, and no netcode.
#pragma once

#include <windows.h>
#include <string.h>

#define l4ac_cmd_NAME     "Local\\L4AC_Cmd_v1"

// Optional channel override, matching L4acShmName() in l4ac_shm.h. Unset/empty
// keeps the default name so existing detectors keep working.
inline const char *L4acCmdName()
{
	static char s_name[128] = {0};
	if (s_name[0])
	{
		return s_name;
	}
	char *env = nullptr;
	size_t len = 0;
	const char *name = l4ac_cmd_NAME;
	if (_dupenv_s(&env, &len, "L4AC_CMD_NAME") == 0 && env)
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
#define l4ac_cmd_MAGIC    0x31434D43u // 'CMC1'
#define l4ac_cmd_VERSION  1u
#define l4ac_cmd_HDR      64u
#define l4ac_cmd_CAP      (64u * 1024u)
#define l4ac_cmd_MAX_REC  1024u

struct L4acCmdHeader
{
	volatile unsigned int magic;
	volatile unsigned int version;
	volatile unsigned int capacity;
	volatile unsigned int write_pos; // owned by the Rust producer
	volatile unsigned int read_pos;  // owned by us
	volatile unsigned int commands;  // producer-side counter, diagnostics only
	unsigned int reserved[10];
};

class L4acCmdQueue
{
public:
	bool Open()
	{
		Close();

		HANDLE map = OpenFileMappingA(FILE_MAP_ALL_ACCESS, FALSE, L4acCmdName());
		if (!map)
		{
			return false;
		}

		void *view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 0);
		if (!view)
		{
			CloseHandle(map);
			return false;
		}

		L4acCmdHeader *hdr = (L4acCmdHeader *)view;
		if (hdr->magic != l4ac_cmd_MAGIC || hdr->version != l4ac_cmd_VERSION ||
			hdr->capacity != l4ac_cmd_CAP)
		{
			UnmapViewOfFile(view);
			CloseHandle(map);
			return false;
		}

		// Keep the section handle: a mapped view alone does not keep the name
		// alive, so a short-lived producer (e.g. `l4ac --send-cmd`)
		// exiting would delete the name and the next producer would create a
		// brand new, empty section that we would never see.
		m_map = map;
		m_view = view;
		m_hdr = hdr;
		m_data = (unsigned char *)view + l4ac_cmd_HDR;
		return true;
	}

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

	bool IsOpen() const { return m_hdr != nullptr; }

	// Pops one command line into out.  Returns false when the ring is empty.
	// A malformed record resynchronises to the producer position instead of
	// spinning on garbage; nothing here can read outside the mapping.
	bool Poll(char *out, int cap)
	{
		if (!m_hdr || cap <= 0)
		{
			return false;
		}

		// acquired load pairs with the producer's release store of write_pos
		unsigned int w = (unsigned int)InterlockedCompareExchange(
			(volatile LONG *)&m_hdr->write_pos, 0, 0);
		unsigned int r = m_hdr->read_pos;

		// A producer that restarted (or a corrupted header) can leave positions
		// that do not describe any record: the consumed window must never exceed
		// the ring, and read_pos must never run past write_pos.
		if (w == r)
		{
			return false;
		}
		// unsigned subtraction already reports "reader ahead of writer" (and
		// therefore a wrapped/corrupt header) as a huge difference; comparing
		// the other way round would treat every normal window as corrupt.
		unsigned int available = w - r;
		if (available > l4ac_cmd_CAP)
		{
			m_hdr->read_pos = w; // cannot describe pending data: drop it
			return false;
		}

		unsigned int pos = r % l4ac_cmd_CAP;
		unsigned int len = 0;
		memcpy(&len, m_data + pos, sizeof(len));
		// len 0 / > MAX_REC / a record that does not fit the unread window: the
		// header cannot have been produced by our writer.
		if (len == 0 || len > l4ac_cmd_MAX_REC)
		{
			m_hdr->read_pos = w; // give up on this record
			return false;
		}

		unsigned int total = (len + 4u + 3u) & ~3u;
		if (total > available || total > l4ac_cmd_CAP)
		{
			m_hdr->read_pos = w; // truncated/corrupt tail, skip the window
			return false;
		}
		unsigned int start = (pos + 4u) % l4ac_cmd_CAP;

		unsigned int want = (len < (unsigned int)(cap - 1)) ? len : (unsigned int)(cap - 1);
		for (unsigned int i = 0; i < want; i++)
		{
			out[i] = (char)m_data[(start + i) % l4ac_cmd_CAP];
		}
		out[want] = '\0';

		m_hdr->read_pos = r + total;
		return true;
	}

private:
	void *m_map = nullptr;
	void *m_view = nullptr;
	L4acCmdHeader *m_hdr = nullptr;
	unsigned char *m_data = nullptr;
};

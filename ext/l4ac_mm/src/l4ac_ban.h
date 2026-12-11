// L4AC -- permanent server blacklist (SteamID based, survives restarts).
//
// The engine's own banid/writeid pair writes banned_user.cfg, but it can only
// ban a *connected* client, and it stores Steam2 strings that our Rust process
// cannot easily match against the SteamID64 values we keep in evidence.  So the
// blacklist lives in its own file next to the addon and is enforced in
// ClientConnect, before the client is ever spawned.
//
//   addons/Left4AntiCheat/bans.txt
//   # comments and blank lines ignored
//   STEAM_1:0:1234567|aim snap confirmed 2026-11-28
//   76561198000000000|teleport history
//
// Only the Rust process writes the file (single writer, no locking needed it
// rewrites atomically via bans.txt.tmp + MoveFileEx); the extension only reads
// it, at Load and whenever the detection process asks for a reload.
#pragma once

#include <stdio.h>
#include <string.h>
#include <windows.h>

#define L4AC_MAX_BANS     4096
#define l4ac_ban_REASON   128
#define L4AC_STEAM2_LEN   32

// STEAM_X:Y:Z -> SteamID64.  Z is the account number, Y the lowest bit.
inline bool L4acSteam2To64(const char *in, unsigned long long *out)
{
	if (!in || !out)
	{
		return false;
	}
	unsigned int x = 0, y = 0, z = 0;
	if (sscanf_s(in, "STEAM_%u:%u:%u", &x, &y, &z) != 3)
	{
		return false;
	}
	*out = 76561197960265728ull + ((unsigned long long)z << 1) + y;
	return true;
}

inline void L4acSteam64To2(unsigned long long sid, char *buf, size_t cap)
{
	if (sid < 76561197960265728ull)
	{
		buf[0] = '\0';
		return;
	}
	unsigned int y = (unsigned int)(sid & 1ull);
	unsigned long long z = (sid - 76561197960265728ull) >> 1;
	_snprintf_s(buf, cap, _TRUNCATE, "STEAM_1:%u:%llu", y, z);
}

// Accepts either representation; "STEAM_..." or a bare 17 digit id.
inline bool L4acParseSteamID(const char *in, unsigned long long *out)
{
	if (!in || !*in || !out)
	{
		return false;
	}
	while (*in == ' ' || *in == '\t')
	{
		in++;
	}
	if (in[0] == 'S' || in[0] == 's')
	{
		return L4acSteam2To64(in, out);
	}
	char *end = nullptr;
	unsigned long long v = _strtoui64(in, &end, 10);
	if (end == in || v < 76561197960265728ull)
	{
		return false;
	}
	*out = v;
	return true;
}

struct L4acBanEntry
{
	unsigned long long sid;
	char reason[l4ac_ban_REASON];
	char when[24];
};

class L4acBanList
{
public:
	void SetPath(const char *p) { _snprintf_s(m_path, sizeof(m_path), _TRUNCATE, "%s", p); }
	const char *Path() const { return m_path; }
	int Count() const { return m_count; }

	int Find(unsigned long long sid) const
	{
		for (int i = 0; i < m_count; i++)
		{
			if (m_entries[i].sid == sid)
			{
				return i;
			}
		}
		return -1;
	}

	bool Contains(unsigned long long sid) const { return sid != 0 && Find(sid) >= 0; }

	const char *ReasonFor(unsigned long long sid) const
	{
		int i = Find(sid);
		return i >= 0 ? m_entries[i].reason : "";
	}

	bool Load()
	{
		m_count = 0;
		if (!m_path[0])
		{
			return false;
		}

		FILE *fp = nullptr;
		if (fopen_s(&fp, m_path, "rb") != 0 || !fp)
		{
			return false; // no file yet is not an error
		}

		char line[512];
		while (fgets(line, sizeof(line), fp) && m_count < L4AC_MAX_BANS)
		{
			char *p = line;
			while (*p == ' ' || *p == '\t')
			{
				p++;
			}
			if (*p == '\0' || *p == '\n' || *p == '\r' || *p == '#')
			{
				continue;
			}

			if (m_count >= L4AC_MAX_BANS)
			{
				break;
			}

			L4acBanEntry *e = &m_entries[m_count];
			ZeroMemory(e, sizeof(*e));

			char *bar = strchr(p, '|');
			if (bar)
			{
				*bar = '\0';
			}

			unsigned long long sid = 0;
			if (!L4acParseSteamID(p, &sid))
			{
				continue;
			}

			e->sid = sid;
			if (bar)
			{
				char *reason = bar + 1;
				char *nl = strpbrk(reason, "\r\n");
				if (nl)
				{
					*nl = '\0';
				}
				_snprintf_s(e->reason, sizeof(e->reason), _TRUNCATE, "%s", reason);
			}
			m_count++;
		}

		fclose(fp);
		return true;
	}

	// The extension only needs Add/Remove for the in-server console commands;
	// the Rust side rewrites the file and asks for a reload.
	bool Add(unsigned long long sid, const char *reason)
	{
		if (sid == 0)
		{
			return false;
		}
		int i = Find(sid);
		if (i >= 0)
		{
			if (reason && *reason)
			{
				_snprintf_s(m_entries[i].reason, l4ac_ban_REASON, _TRUNCATE, "%s", reason);
			}
			return Save();
		}
		if (m_count >= L4AC_MAX_BANS)
		{
			return false;
		}
		L4acBanEntry *e = &m_entries[m_count++];
		ZeroMemory(e, sizeof(*e));
		e->sid = sid;
		_snprintf_s(e->reason, l4ac_ban_REASON, _TRUNCATE, "%s", reason ? reason : "");
		return Save();
	}

	bool Remove(unsigned long long sid)
	{
		int i = Find(sid);
		if (i < 0)
		{
			return false;
		}
		for (int k = i; k + 1 < m_count; k++)
		{
			m_entries[k] = m_entries[k + 1];
		}
		m_count--;
		return Save();
	}

	bool Save() const
	{
		if (!m_path[0])
		{
			return false;
		}

		char tmp[MAX_PATH];
		_snprintf_s(tmp, sizeof(tmp), _TRUNCATE, "%s.tmp", m_path);

		FILE *fp = nullptr;
		if (fopen_s(&fp, tmp, "wb") != 0 || !fp)
		{
			return false;
		}

		fprintf(fp, "# L4AC server blacklist -- one SteamID per line: id|reason\n");
		fprintf(fp, "# written by the extension (l4ac_banid) or by the detection process\n");
		for (int i = 0; i < m_count; i++)
		{
			char sid2[L4AC_STEAM2_LEN];
			L4acSteam64To2(m_entries[i].sid, sid2, sizeof(sid2));
			fprintf(fp, "%s|%s\n", sid2, m_entries[i].reason);
		}
		fclose(fp);

		return MoveFileExA(tmp, m_path, MOVEFILE_REPLACE_EXISTING) ? true : false;
	}

private:
	L4acBanEntry m_entries[L4AC_MAX_BANS];
	int m_count = 0;
	char m_path[MAX_PATH] = { 0 };
};

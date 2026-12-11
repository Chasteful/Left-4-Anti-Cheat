// L4AC -- enforcement: kick / permanent SteamID blacklist.
#include "enforcement/l4ac_enforcement.h"

#include <iclient.h>       // IClient::Disconnect
#include <inetchannel.h>   // INetChannel::GetMsgHandler

#include "core/l4ac_context.h"
#include "core/l4ac_log.h"
#include "server/l4ac_player.h"

// Shown in the server's kick message (and therefore on the client's screen).
// Deliberately generic: the player must not learn which check fired.
static char g_kick_notice[64] = "L4AC";

// Lifetime accounting (not used for decisions; kept for the log/evidence view).
static unsigned long long g_kicks = 0;
static unsigned long long g_bans_applied = 0;

// A kick is visible in chat ("Kicked by Console: L4AC") but the reason only
// goes to our log / evidence file, so a cheater cannot tune against the rules.
bool L4acKickSlot(int slot, const char *reason, const char *source, const char *message)
{
	edict_t *e = L4acEdictForSlot(slot);
	if (!e)
	{
		L4AC_Log("kick slot=%d: not connected", slot);
		return false;
	}

	int userid = g_L4AC.engine->GetPlayerUserId(e);
	if (userid <= 0)
	{
		L4AC_Log("kick slot=%d: no userid", slot);
		return false;
	}

	// Preferred route: talk to the client object directly. The "kickid" console
	// command is unreliable here (L4D2 answers "Error, bad server command kickid"
	// when it comes through ServerCommand, and on a listen server ServerCommand is
	// executed in the host's client buffer), so use IClient::Disconnect like
	// SourceMod's CPlayer::Kick does.
	IClient *client = nullptr;
	if (INetChannelInfo *nci = g_L4AC.engine->GetPlayerNetInfo(slot))
	{
		if (INetChannel *chan = static_cast<INetChannel *>(nci))
		{
			if (INetChannelHandler *h = chan->GetMsgHandler())
			{
				client = static_cast<IClient *>(h);
			}
		}
	}

	// The operator can opt into showing which check fired (`notice_reason` in
	// configs.toml), in which case the detector sends the literal text through
	// the `kickmsg` verb instead of the bare notice.
	const char *notice = (message && message[0]) ? message : g_kick_notice;

	if (client)
	{
		client->Disconnect("%s", notice);
	}
	else
	{
		char cmd[256];
		_snprintf_s(cmd, sizeof(cmd), _TRUNCATE, "kickid %d %s\n", userid, notice);
		g_L4AC.engine->ServerCommand(cmd);
	}
	g_kicks++;

	L4AC_Log("kick slot=%d userid=%d src=%s reason=%s notice=\"%s\"", slot, userid, source,
		reason ? reason : "", notice);

	if (g_L4AC.shm.IsOpen())
	{
		char line[192];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "slot=%d userid=%d src=%s reason=%s", slot, userid,
			source ? source : "", reason ? reason : "");
		g_L4AC.shm.Write(L4AC_EV_LOG, 0, L4acTick(), (uint32_t)slot, L4acSteamID(e), line, (uint32_t)strlen(line));
	}
	return true;
}

void L4acKickSteamID(uint64_t sid, const char *reason, const char *source)
{
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	if (!gv || !gv->pEdicts || sid == 0)
	{
		return;
	}
	for (int i = 1; i <= (int)g_L4AC.maxclients && i < 256; i++)
	{
		edict_t *e = &gv->pEdicts[i];
		if (e->IsFree())
		{
			continue;
		}
		if (L4acSteamID(e) == sid)
		{
			L4acKickSlot(i, reason, source);
		}
	}
}

bool L4acBanSteamID(uint64_t sid, const char *reason, const char *source)
{
	if (sid == 0)
	{
		return false;
	}
	char s2[L4AC_STEAM2_LEN];
	L4acSteam64To2(sid, s2, sizeof(s2));

	g_L4AC.bans.Add(sid, reason);
	g_bans_applied++;

	L4AC_Log("ban %s (%llu) src=%s reason=%s (blacklist now %d)",
		s2[0] ? s2 : "?", (unsigned long long)sid, source, reason ? reason : "", g_L4AC.bans.Count());

	if (g_L4AC.shm.IsOpen())
	{
		char line[192];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "ban sid=%s src=%s reason=%s", s2[0] ? s2 : "?",
			source ? source : "", reason ? reason : "");
		g_L4AC.shm.Write(L4AC_EV_LOG, 0, L4acTick(), L4AC_SLOT_NONE, sid, line, (uint32_t)strlen(line));
	}

	L4acKickSteamID(sid, reason, "ban");
	return true;
}

// ClientConnect is the cheapest place to refuse a banned player: no entity is
// spawned, no snapshot is sent.  Returns the rejection text, or nullptr.
const char *L4acRejectReason(edict_t *pEntity)
{
	if (!L4acBanCount() || !pEntity)
	{
		return nullptr;
	}
	uint64_t sid = L4acSteamID(pEntity);
	if (sid == 0)
	{
		return nullptr; // not authenticated yet; ClientPutInServer re-checks
	}
	if (!L4acIsBanned(sid))
	{
		return nullptr;
	}
	L4AC_Log("rejecting banned client slot=%d sid=%llu reason=%s", L4acEdictIndex(pEntity),
		(unsigned long long)sid, L4acBanReason(sid));
	return "You are banned from this server";
}

void L4acInitBans(const char *path)
{
	g_L4AC.bans.SetPath(path);
	g_L4AC.bans.Load();
}

bool L4acIsBanned(uint64_t sid)
{
	return g_L4AC.bans.Contains(sid);
}

const char *L4acBanReason(uint64_t sid)
{
	return g_L4AC.bans.ReasonFor(sid);
}

int L4acBanCount()
{
	return g_L4AC.bans.Count();
}

const char *L4acBanPath()
{
	return g_L4AC.bans.Path();
}

bool L4acUnbanSteamID(uint64_t sid)
{
	return g_L4AC.bans.Remove(sid);
}

void L4acReloadBans()
{
	g_L4AC.bans.Load();
}

void L4acSetKickNotice(const char *text)
{
	_snprintf_s(g_kick_notice, sizeof(g_kick_notice), _TRUNCATE, "%s", text);
	if (g_kick_notice[0] == '\0')
	{
		_snprintf_s(g_kick_notice, sizeof(g_kick_notice), _TRUNCATE, "%s", "L4AC");
	}
}

const char *L4acKickNotice()
{
	return g_kick_notice;
}

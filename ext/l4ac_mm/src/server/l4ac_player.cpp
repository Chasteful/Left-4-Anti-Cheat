// L4AC -- client identity, eye origin and slot lookups.
#include "server/l4ac_player.h"

#include <cdll_int.h>        // player_info_t (name / xuid)
#include <PlayerState.h>     // CPlayerState::v_angle / deadflag
#include <iserverunknown.h>  // edict_t::GetUnknown
#include <ICollideable.h>    // world-space origin of an entity

#include "core/l4ac_context.h"
#include "core/l4ac_log.h"

int L4acEdictIndex(edict_t *pEntity)
{
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	if (!pEntity || !gv || !gv->pEdicts)
	{
		return -1;
	}
	return (int)(pEntity - gv->pEdicts);
}

// SteamID64 of a client (0 for bots / not yet authenticated). L4D2 fills
// player_info_t.xuid in cdll_int.h; the engine's authenticated id string is kept
// as a fallback so an identity record always has something stable to key on.
uint64_t L4acSteamID(edict_t *pEntity)
{
	if (!g_L4AC.engine || !pEntity)
	{
		return 0;
	}
	// hl2sdk-l4d2: GetPlayerInfo(int playerIndex, player_info_t*) -- edict index
	int idx = L4acEdictIndex(pEntity);
	if (idx <= 0)
	{
		return 0;
	}
	player_info_t pi;
	if (g_L4AC.engine->GetPlayerInfo(idx, &pi) && pi.xuid != 0)
	{
		return pi.xuid;
	}

	// At ClientConnect the player_info_t is not filled in yet, but the engine
	// already knows the authenticated SteamID string ("STEAM_1:0:12345").
	const char *nid = g_L4AC.engine->GetPlayerNetworkIDString(pEntity);
	unsigned long long sid = 0;
	if (nid && L4acParseSteamID(nid, &sid))
	{
		return (uint64_t)sid;
	}
	return 0;
}

const char *L4acPlayerName(edict_t *pEntity, char *buf, size_t buflen)
{
	buf[0] = '\0';
	if (!g_L4AC.engine || !pEntity)
	{
		return buf;
	}
	int idx = L4acEdictIndex(pEntity);
	if (idx <= 0)
	{
		return buf;
	}
	player_info_t pi;
	if (g_L4AC.engine->GetPlayerInfo(idx, &pi))
	{
		_snprintf_s(buf, buflen, _TRUNCATE, "%s", pi.name);
	}
	return buf;
}

// Names/steamids are only known once the engine has filled player_info_t, and a
// detector restart mid-round would otherwise stay nameless until the next
// reconnect -- so re-emit the identity, throttled to once per 5 s per slot.
void L4acEmitPlayerInfo(edict_t *pEntity)
{
	if (!g_L4AC.shm.IsOpen() || !pEntity)
	{
		return;
	}
	int idx = L4acEdictIndex(pEntity);
	if (idx <= 0 || idx >= 256)
	{
		return;
	}
	DWORD now = GetTickCount();
	if (g_L4AC.ident_ms[idx] != 0 && now - g_L4AC.ident_ms[idx] < 5000)
	{
		return;
	}
	char nm[64];
	L4acPlayerName(pEntity, nm, sizeof(nm));
	if (nm[0] == '\0')
	{
		return; // not fully in game yet; the next command retries
	}
	g_L4AC.ident_ms[idx] = now;
	uint64_t sid = L4acSteamID(pEntity);
	// The eye snapshot is the only other source of the fakeclient flag, but it
	// runs from GameFrame and GameFrame stops while the server hibernates -- a
	// survivor bot that replaces a player who dropped can therefore join with
	// no eye event at all. Carry the flag on the identity as well.
	player_info_t pi;
	ZeroMemory(&pi, sizeof(pi));
	int fake = 0;
	if (g_L4AC.engine && g_L4AC.engine->GetPlayerInfo(idx, &pi) && pi.fakeplayer)
	{
		fake = 1;
	}
	char line[192];
	_snprintf_s(line, sizeof(line), _TRUNCATE, "name=%s sid=%llu bot=%d", nm, (unsigned long long)sid, fake);
	g_L4AC.shm.Write(L4AC_EV_PLAYER_INFO, 0, L4acTick(), (uint32_t)idx, sid, line, (uint32_t)strlen(line));
}

// Head position of an entity that is not a player (a common infected). The game
// dll's CBaseEntity layout is private, so read the collideable instead: the
// collision origin plus 85% of the standing box height lands on the head.
bool L4acEntityHead(edict_t *e, Vector *out)
{
	IServerUnknown *unk = (e != nullptr) ? e->GetUnknown() : nullptr;
	if (!unk)
	{
		return false;
	}
	ICollideable *col = unk->GetCollideable();
	if (!col)
	{
		return false;
	}
	const Vector &o = col->GetCollisionOrigin();
	const Vector &mn = col->OBBMins();
	const Vector &mx = col->OBBMaxs();
	out->x = o.x;
	out->y = o.y;
	out->z = o.z + (mx.z - mn.z) * 0.85f;
	return true;
}

// Eye origin + the angles the server actually holds for each player, sampled at
// 5 Hz (every 6th frame). ClientEarPosition and CPlayerState come straight from
// IServerGameClients, so this needs no knowledge of CBaseEntity's layout.
void L4acEmitEyeSnapshot(void)
{
	if (!g_L4AC.engine || !g_L4AC.gameclients || !g_L4AC.shm.IsOpen() || g_L4AC.maxclients == 0)
	{
		return;
	}
	// 5 Hz is plenty for a teleport check and keeps the ring cheap.
	if ((g_L4AC.frames % 6) != 0)
	{
		return;
	}
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	if (!gv || !gv->pEdicts)
	{
		return;
	}
	for (int i = 1; i <= (int)g_L4AC.maxclients; i++)
	{
		edict_t *e = &gv->pEdicts[i];
		if (!e || e->IsFree())
		{
			continue;
		}
		CPlayerState *ps = g_L4AC.gameclients->GetPlayerState(e);
		if (!ps)
		{
			continue;
		}
		Vector ear(0.0f, 0.0f, 0.0f);
		g_L4AC.gameclients->ClientEarPosition(e, &ear);
		if (ear.x == 0.0f && ear.y == 0.0f && ear.z == 0.0f)
		{
			continue; // empty slot, not a player
		}
		// Keep the identity fresh for late-joining UIs: a player who never
		// types a command would otherwise stay nameless until they reconnect.
		L4acEmitPlayerInfo(e);
		QAngle va = ps->v_angle;
		// Bots have no client behind them: their eye origin teleports whenever
		// the AI moves them, which would otherwise look like a position hack.
		player_info_t pi;
		ZeroMemory(&pi, sizeof(pi));
		int fake = 0;
		if (g_L4AC.engine->GetPlayerInfo(i, &pi) && pi.fakeplayer)
		{
			fake = 1;
		}
		char line[176];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "eye=%.1f,%.1f,%.1f va=%.1f,%.1f,%.1f bot=%d dead=%d",
			ear.x, ear.y, ear.z, va.x, va.y, va.z, fake, ps->deadflag ? 1 : 0);
		g_L4AC.shm.Write(L4AC_EV_PLAYER_EYE, 0, L4acTick(), (uint32_t)i, L4acSteamID(e), line, (uint32_t)strlen(line));
	}
}

edict_t *L4acEdictForSlot(int slot)
{
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	if (!gv || !gv->pEdicts || slot <= 0 || slot >= 256)
	{
		return nullptr;
	}
	edict_t *e = &gv->pEdicts[slot];
	if (e->IsFree())
	{
		return nullptr;
	}
	return e;
}

// Server-side IVEngineServer has no userid -> edict map (only IVEngineClient
// does), but L4D2 has at most 32 client slots; resolve by asking the engine for
// each live slot's userid. Game events fire per hit, not per frame, so the scan
// is cheap.
int L4acSlotForUserID(int userid)
{
	if (userid == 0)
	{
		return -1;
	}
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	if (!gv || !gv->pEdicts)
	{
		return -1;
	}
	int limit = g_L4AC.maxclients > 0 ? (int)g_L4AC.maxclients : 64;
	if (limit > 255)
	{
		limit = 255;
	}
	for (int i = 1; i <= limit; i++)
	{
		edict_t *e = &gv->pEdicts[i];
		if (e->IsFree())
		{
			continue;
		}
		if (g_L4AC.engine->GetPlayerUserId(e) == userid)
		{
			return i;
		}
	}
	return -1;
}

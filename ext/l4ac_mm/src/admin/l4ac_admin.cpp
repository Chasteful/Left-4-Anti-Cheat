// L4AC -- in-server console commands (admin use; the detection process uses
// the ring instead).
#include "admin/l4ac_admin.h"

#include <stdlib.h> // atoi

#include "core/l4ac_context.h"
#include "core/l4ac_log.h"
#include "enforcement/l4ac_enforcement.h"
#include "server/l4ac_player.h"

static void Cmd_L4acKickid(const CCommand &args)
{
	if (args.ArgC() < 2)
	{
		L4AC_Log("mac_kickid: usage: mac_kickid <userid> [reason]");
		return;
	}
	int userid = atoi(args.Arg(1));
	int slot = L4acSlotForUserID(userid);
	if (slot < 0)
	{
		L4AC_Log("mac_kickid: no player with userid %d", userid);
		return;
	}
	L4acKickSlot(slot, args.ArgC() > 2 ? args.Arg(2) : "manual", "admin");
}

static void Cmd_L4acBanid(const CCommand &args)
{
	if (args.ArgC() < 2)
	{
		L4AC_Log("l4ac_banid: usage: l4ac_banid <userid> [reason]");
		return;
	}
	int userid = atoi(args.Arg(1));
	int slot = L4acSlotForUserID(userid);
	if (slot < 0)
	{
		L4AC_Log("l4ac_banid: no player with userid %d", userid);
		return;
	}
	edict_t *e = L4acEdictForSlot(slot);
	uint64_t sid = e ? L4acSteamID(e) : 0;
	if (sid == 0)
	{
		L4AC_Log("l4ac_banid: slot %d has no SteamID yet", slot);
		return;
	}
	L4acBanSteamID(sid, args.ArgC() > 2 ? args.Arg(2) : "manual", "admin");
}

static void Cmd_L4acUnban(const CCommand &args)
{
	if (args.ArgC() < 2)
	{
		L4AC_Log("mac_unban: usage: mac_unban <steamid64|STEAM_1:y:z>");
		return;
	}
	unsigned long long sid = 0;
	if (!L4acParseSteamID(args.Arg(1), &sid))
	{
		L4AC_Log("mac_unban: bad steamid \"%s\"", args.Arg(1));
		return;
	}
	bool ok = L4acUnbanSteamID(sid);
	L4AC_Log("mac_unban %llu -> %s (blacklist now %d)", sid, ok ? "removed" : "not present", L4acBanCount());
}

static void Cmd_L4acBans(const CCommand &args)
{
	(void)args;
	L4AC_Log("l4ac_bans: %d entr%s in %s", L4acBanCount(), L4acBanCount() == 1 ? "y" : "ies", L4acBanPath());
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	for (int i = 1; i <= (int)g_L4AC.maxclients && gv && gv->pEdicts; i++)
	{
		edict_t *e = &gv->pEdicts[i];
		if (e->IsFree())
		{
			continue;
		}
		uint64_t sid = L4acSteamID(e);
		if (sid == 0)
		{
			continue;
		}
		char s2[L4AC_STEAM2_LEN];
		L4acSteam64To2(sid, s2, sizeof(s2));
		L4AC_Log("l4ac_bans: slot=%d userid=%d %s", i, g_L4AC.engine->GetPlayerUserId(e), s2);
	}
}

static ConCommand s_cmd_kickid("mac_kickid", Cmd_L4acKickid, "L4AC: kick a player by userid", 0);
static ConCommand s_cmd_banid("l4ac_banid", Cmd_L4acBanid, "L4AC: ban a player's SteamID", 0);
static ConCommand s_cmd_unban("mac_unban", Cmd_L4acUnban, "L4AC: remove a SteamID from the blacklist", 0);
static ConCommand s_cmd_bans("l4ac_bans", Cmd_L4acBans, "L4AC: list the blacklist / connected SteamIDs", 0);

void L4acRegisterAdminCommands(void)
{
	if (!g_L4AC.cvar)
	{
		return;
	}
	g_L4AC.cvar->RegisterConCommand(&s_cmd_kickid);
	g_L4AC.cvar->RegisterConCommand(&s_cmd_banid);
	g_L4AC.cvar->RegisterConCommand(&s_cmd_unban);
	g_L4AC.cvar->RegisterConCommand(&s_cmd_bans);
	g_L4AC.cmds_registered = true;
	L4AC_Log("console commands: mac_kickid l4ac_banid mac_unban l4ac_bans");
}

void L4acUnregisterAdminCommands(void)
{
	if (!g_L4AC.cmds_registered || !g_L4AC.cvar)
	{
		return;
	}
	g_L4AC.cvar->UnregisterConCommand(&s_cmd_kickid);
	g_L4AC.cvar->UnregisterConCommand(&s_cmd_banid);
	g_L4AC.cvar->UnregisterConCommand(&s_cmd_unban);
	g_L4AC.cvar->UnregisterConCommand(&s_cmd_bans);
	g_L4AC.cmds_registered = false;
}

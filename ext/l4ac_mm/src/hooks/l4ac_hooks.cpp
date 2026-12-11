// L4AC -- SourceHook installation and the hook callbacks themselves.
//
// The SH_DECL_* block below emits the hook vtable glue, so it must live in
// exactly one translation unit (this one).
#include "hooks/l4ac_hooks.h"

#include <eiface.h>
#include <cdll_int.h>

#include "plugin/l4ac_plugin.h"

#include "core/l4ac_context.h"
#include "core/l4ac_log.h"
#include "core/l4ac_profiler.h"
#include "detection/l4ac_usercmd.h"
#include "enforcement/l4ac_commands.h"
#include "enforcement/l4ac_enforcement.h"
#include "server/l4ac_combat.h"
#include "server/l4ac_player.h"
#include "server/l4ac_server.h"

SH_DECL_HOOK1_void(IServerGameDLL, GameFrame, SH_NOATTRIB, 0, bool);
SH_DECL_HOOK2_void(IServerGameClients, ClientCommand, SH_NOATTRIB, 0, edict_t *, const CCommand &);
SH_DECL_HOOK6(IServerGameDLL, LevelInit, SH_NOATTRIB, 0, bool, char const *, char const *, char const *, char const *, bool, bool);
SH_DECL_HOOK3_void(IServerGameDLL, ServerActivate, SH_NOATTRIB, 0, edict_t *, int, int);
SH_DECL_HOOK1_void(IServerGameDLL, PreClientUpdate, SH_NOATTRIB, 0, bool);
SH_DECL_HOOK5(IServerGameClients, ClientConnect, SH_NOATTRIB, 0, bool, edict_t *, const char *, const char *, char *, int);
SH_DECL_HOOK1_void(IServerGameClients, ClientDisconnect, SH_NOATTRIB, 0, edict_t *);
SH_DECL_HOOK2_void(IServerGameClients, ClientPutInServer, SH_NOATTRIB, 0, edict_t *, char const *);
SH_DECL_HOOK7(IServerGameClients, ProcessUsercmds, SH_NOATTRIB, 0, float, edict_t *, bf_read *, int, int, int, bool, bool);

bool L4acInstallHooks(L4ACPlugin *plugin, L4acHookIds *ids)
{
	int h1 = SH_ADD_HOOK_MEMFUNC(IServerGameDLL, GameFrame, g_L4AC.gamedll, plugin, &L4ACPlugin::Hook_GameFrame, true);
	int h2 = SH_ADD_HOOK_MEMFUNC(IServerGameClients, ClientCommand, g_L4AC.gameclients, plugin, &L4ACPlugin::Hook_ClientCommand, false);
	int h3 = SH_ADD_HOOK_MEMFUNC(IServerGameDLL, LevelInit, g_L4AC.gamedll, plugin, &L4ACPlugin::Hook_LevelInit, true);
	int h4 = SH_ADD_HOOK_MEMFUNC(IServerGameDLL, ServerActivate, g_L4AC.gamedll, plugin, &L4ACPlugin::Hook_ServerActivate, true);
	int h5 = SH_ADD_HOOK_MEMFUNC(IServerGameDLL, PreClientUpdate, g_L4AC.gamedll, plugin, &L4ACPlugin::Hook_PreClientUpdate, true);
	int h6 = SH_ADD_HOOK_MEMFUNC(IServerGameClients, ClientConnect, g_L4AC.gameclients, plugin, &L4ACPlugin::Hook_ClientConnect, false);
	int h7 = SH_ADD_HOOK_MEMFUNC(IServerGameClients, ClientDisconnect, g_L4AC.gameclients, plugin, &L4ACPlugin::Hook_ClientDisconnect, false);
	int h8 = SH_ADD_HOOK_MEMFUNC(IServerGameClients, ClientPutInServer, g_L4AC.gameclients, plugin, &L4ACPlugin::Hook_ClientPutInServer, false);
	int h9 = SH_ADD_HOOK_MEMFUNC(IServerGameClients, ProcessUsercmds, g_L4AC.gameclients, plugin, &L4ACPlugin::Hook_ProcessUsercmds, false);
	g_L4AC.hooks_added = true;

	L4AC_Log("hook add: GameFrame=%d ClientCommand=%d LevelInit=%d ServerActivate=%d PreClientUpdate=%d "
		"ClientConnect=%d ClientDisconnect=%d PutInServer=%d ProcessUsercmds=%d (ids 0=fail)",
		h1, h2, h3, h4, h5, h6, h7, h8, h9);

	ids->gameframe = h1;
	ids->clientcommand = h2;
	ids->levelinit = h3;
	ids->serveractivate = h4;
	ids->preclientupdate = h5;
	ids->clientconnect = h6;
	ids->clientdisconnect = h7;
	ids->putinserver = h8;
	ids->processusercmds = h9;
	return true;
}

void L4acRemoveHooks(L4ACPlugin *plugin)
{
	if (!g_L4AC.hooks_added)
	{
		return;
	}
	SH_REMOVE_HOOK_MEMFUNC(IServerGameClients, ProcessUsercmds, g_L4AC.gameclients, plugin, &L4ACPlugin::Hook_ProcessUsercmds, false);
	SH_REMOVE_HOOK_MEMFUNC(IServerGameClients, ClientPutInServer, g_L4AC.gameclients, plugin, &L4ACPlugin::Hook_ClientPutInServer, false);
	SH_REMOVE_HOOK_MEMFUNC(IServerGameClients, ClientDisconnect, g_L4AC.gameclients, plugin, &L4ACPlugin::Hook_ClientDisconnect, false);
	SH_REMOVE_HOOK_MEMFUNC(IServerGameClients, ClientConnect, g_L4AC.gameclients, plugin, &L4ACPlugin::Hook_ClientConnect, false);
	SH_REMOVE_HOOK_MEMFUNC(IServerGameDLL, PreClientUpdate, g_L4AC.gamedll, plugin, &L4ACPlugin::Hook_PreClientUpdate, true);
	SH_REMOVE_HOOK_MEMFUNC(IServerGameDLL, ServerActivate, g_L4AC.gamedll, plugin, &L4ACPlugin::Hook_ServerActivate, true);
	SH_REMOVE_HOOK_MEMFUNC(IServerGameDLL, LevelInit, g_L4AC.gamedll, plugin, &L4ACPlugin::Hook_LevelInit, true);
	SH_REMOVE_HOOK_MEMFUNC(IServerGameClients, ClientCommand, g_L4AC.gameclients, plugin, &L4ACPlugin::Hook_ClientCommand, false);
	SH_REMOVE_HOOK_MEMFUNC(IServerGameDLL, GameFrame, g_L4AC.gamedll, plugin, &L4ACPlugin::Hook_GameFrame, true);
	g_L4AC.hooks_added = false;
}

// ---------------------------------------------------------------------------
// hook callbacks
// ---------------------------------------------------------------------------

bool L4ACPlugin::Hook_LevelInit(char const *map, char const *ents, char const *old, char const *land, bool load, bool bg)
{
	L4AC_CONLOG("LevelInit map=%s load=%d bg=%d (frames=%llu)", map ? map : "?", (int)load, (int)bg, g_L4AC.frames);

	if (map)
	{
		_snprintf_s(g_L4AC.mapname, sizeof(g_L4AC.mapname), _TRUNCATE, "%s", map);
		g_L4AC.shm.UpdateServerInfo(g_L4AC.mapname, 0, 1.0f / 30.0f, 0, 0);
		g_L4AC.shm.Write(L4AC_EV_LEVEL_INIT, 0, L4acTick(), L4AC_SLOT_SERVER, 0, map, (uint32_t)strlen(map));
		g_L4AC.shm.Heartbeat();
	}

	RETURN_META_VALUE(MRES_IGNORED, false);
}

void L4ACPlugin::Hook_ServerActivate(edict_t *edicts, int count, int maxclients)
{
	L4AC_CONLOG("ServerActivate edicts=%d maxclients=%d (frames=%llu)", count, maxclients, g_L4AC.frames);

	L4acForceHibernateOff();
	L4acEnsureGameEventHooks();

	g_L4AC.maxclients = (uint32_t)maxclients;
	g_L4AC.shm.UpdateServerInfo(g_L4AC.mapname, 0, 1.0f / 30.0f, g_L4AC.maxclients, g_L4AC.player_count);
	{
		char info[64];
		_snprintf_s(info, sizeof(info), _TRUNCATE, "edicts=%d maxclients=%d", count, maxclients);
		g_L4AC.shm.Write(L4AC_EV_SERVER_ACTIVATE, 0, L4acTick(), L4AC_SLOT_SERVER, 0, info, (uint32_t)strlen(info));
	}
	g_L4AC.shm.Heartbeat();

	RETURN_META(MRES_IGNORED);
}

void L4ACPlugin::Hook_PreClientUpdate(bool simulating)
{
	static unsigned long long pc = 0;
	if (++pc <= 3 || (pc % 120) == 0)
	{
		L4AC_CONLOG("PreClientUpdate %llu simulating=%d frames=%llu", pc, (int)simulating, g_L4AC.frames);
	}
	RETURN_META(MRES_IGNORED);
}

void L4ACPlugin::Hook_GameFrame(bool simulating)
{
	double t0 = L4acQpc();
	g_L4AC.frames++;
	L4acEmitEyeSnapshot();
	double t_eye = L4acQpc();

	// Cheap: one volatile read when the ring is empty. The detector pushes at
	// most a handful of admin commands per round.
	L4acPollCommands(4);
	double t_poll = L4acQpc();

	// 1 Hz heartbeat + server info refresh; the reader uses the heartbeat to
	// tell "server gone" from "server idle".
	if ((g_L4AC.frames % 30) == 0 && g_L4AC.shm.IsOpen())
	{
		CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
		g_L4AC.shm.UpdateServerInfo(g_L4AC.mapname,
			gv ? (uint32_t)gv->tickcount : (uint32_t)g_L4AC.frames,
			gv ? gv->interval_per_tick : (1.0f / 30.0f),
			g_L4AC.maxclients, g_L4AC.player_count);
		g_L4AC.shm.Heartbeat();
	}

	if (g_L4AC.frames <= 3)
	{
		L4AC_CONLOG("first frame %llu simulating=%d", g_L4AC.frames, (int)simulating);
	}
	else if (g_L4AC.frames - g_L4AC.last_log_frame >= 60)
	{
		g_L4AC.last_log_frame = g_L4AC.frames;
		L4AC_CONLOG("frames=%llu commands=%llu simulating=%d", g_L4AC.frames, g_L4AC.commands, (int)simulating);
	}

	L4acProfFrame(t_eye - t0, t_poll - t_eye, L4acQpc() - t0);
	if ((g_L4AC.frames % 300) == 0)
	{
		L4acProfFlush();
	}

	RETURN_META(MRES_IGNORED);
}

void L4ACPlugin::Hook_ClientCommand(edict_t *pEntity, const CCommand &args)
{
	double t0 = L4acQpc();
	g_L4AC.commands++;

	const char *cmd = args.ArgC() > 0 ? args.Arg(0) : "";
	int idx = L4acEdictIndex(pEntity);
	L4acEmitPlayerInfo(pEntity);

	if (g_L4AC.commands <= 200)
	{
		L4AC_CONLOG("ClientCommand[%d] player=%d cmd=\"%s\" argc=%d", (int)g_L4AC.commands, idx, cmd, args.ArgC());
	}

	if (g_L4AC.shm.IsOpen())
	{
		char line[256];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "cmd=%s argc=%d", cmd, args.ArgC());
		g_L4AC.shm.Write(L4AC_EV_CLIENT_COMMAND, 0, L4acTick(), (idx >= 0) ? (uint32_t)idx : L4AC_SLOT_NONE,
			L4acSteamID(pEntity), line, (uint32_t)strlen(line));
	}

	// The client command body is not profiled separately (the original only
	// stamped it); t0 is kept so the frame budget stays unchanged.
	(void)t0;

	RETURN_META(MRES_IGNORED);
}

// ---------------------------------------------------------------------------
// client lifecycle + usercmd capture (raw events only, no judgement)
// ---------------------------------------------------------------------------

bool L4ACPlugin::Hook_ClientConnect(edict_t *pEntity, const char *pszName, const char *pszAddress,
	char *reject, int maxrejectlen)
{
	int idx = L4acEdictIndex(pEntity);
	L4AC_CONLOG("ClientConnect slot=%d name=%s addr=%s", idx, pszName ? pszName : "?", pszAddress ? pszAddress : "?");

	// Blacklist: refuse before anything is spawned or snapshotted.
	if (const char *why = L4acRejectReason(pEntity))
	{
		L4AC_CONLOG("ClientConnect REJECTED slot=%d (%s)", idx, why);
		if (reject && maxrejectlen > 0)
		{
			_snprintf_s(reject, (size_t)maxrejectlen, _TRUNCATE, "%s", why);
		}
		RETURN_META_VALUE(MRES_SUPERCEDE, false);
	}

	if (g_L4AC.shm.IsOpen())
	{
		char line[256];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "name=%s addr=%s", pszName ? pszName : "?", pszAddress ? pszAddress : "?");
		g_L4AC.shm.Write(L4AC_EV_PLAYER_CONNECT, 0, L4acTick(), (idx >= 0) ? (uint32_t)idx : L4AC_SLOT_NONE, 0,
			line, (uint32_t)strlen(line));
	}

	RETURN_META_VALUE(MRES_IGNORED, true);
}

void L4ACPlugin::Hook_ClientDisconnect(edict_t *pEntity)
{
	int idx = L4acEdictIndex(pEntity);
	L4AC_CONLOG("ClientDisconnect slot=%d", idx);

	if (idx > 0 && idx < 256 && g_L4AC.player_slot[idx])
	{
		g_L4AC.player_slot[idx] = false;
		g_L4AC.ident_ms[idx] = 0;
		if (g_L4AC.player_count > 0)
		{
			g_L4AC.player_count--;
		}
	}

	if (g_L4AC.shm.IsOpen())
	{
		// Special infected (and survivor) bots are despawned through the same
		// ClientDisconnect path as real players. They are engine AI, not a
		// client leaving, so relaying the record produced a DISCONNECT alert for
		// every charger/smoker/hunter death and respawn. The detector also
		// filters `bot` slots out of DISCONNECT, but suppress it at the source
		// so old detectors do not see the false event either.
		player_info_t pi;
		ZeroMemory(&pi, sizeof(pi));
		bool isbot = idx > 0 && g_L4AC.engine && g_L4AC.engine->GetPlayerInfo(idx, &pi) && pi.fakeplayer;
		if (isbot)
		{
			L4AC_CONLOG("ClientDisconnect slot=%d is a fake client; no record", idx);
		}
		else
		{
			char line[64];
			_snprintf_s(line, sizeof(line), _TRUNCATE, "slot=%d", idx);
			g_L4AC.shm.Write(L4AC_EV_PLAYER_DISCONNECT, 0, L4acTick(), (idx >= 0) ? (uint32_t)idx : L4AC_SLOT_NONE, 0,
				line, (uint32_t)strlen(line));
		}
	}

	RETURN_META(MRES_IGNORED);
}

void L4ACPlugin::Hook_ClientPutInServer(edict_t *pEntity, char const *playername)
{
	int idx = L4acEdictIndex(pEntity);
	L4AC_CONLOG("ClientPutInServer slot=%d name=%s", idx, playername ? playername : "?");

	if (idx > 0 && idx < 256 && !g_L4AC.player_slot[idx])
	{
		g_L4AC.player_slot[idx] = true;
		g_L4AC.player_count++;
	}

	// now that the client is fully in the game GetPlayerInfo() has the
	// authoritative name + SteamID64; everything else keys off this record
	char nm[96];
	L4acPlayerName(pEntity, nm, sizeof(nm));
	uint64_t sid = L4acSteamID(pEntity);
	L4AC_CONLOG("ClientPutInServer ident slot=%d name=%s sid=%llu", idx, nm, (unsigned long long)sid);
	g_L4AC.ident_ms[idx > 0 && idx < 256 ? idx : 0] = 0; // force an immediate PLAYER_INFO emit

	// Second blacklist chance: at ClientConnect the SteamID may not have been
	// available yet, so a banned player can slip in as "unauthenticated".
	if (sid != 0 && L4acIsBanned(sid))
	{
		L4AC_CONLOG("ClientPutInServer REJECTED slot=%d sid=%llu reason=%s", idx,
			(unsigned long long)sid, L4acBanReason(sid));
		char cmd[256];
		int userid = g_L4AC.engine->GetPlayerUserId(pEntity);
		_snprintf_s(cmd, sizeof(cmd), _TRUNCATE, "kickid %d %s", userid, L4acKickNotice());
		g_L4AC.engine->ServerCommand(cmd);
		RETURN_META(MRES_IGNORED);
	}

	if (g_L4AC.shm.IsOpen())
	{
		// Go through the one emitter so the identity carries the fakeclient
		// flag; the inline copy here used to write "name=sid" only, and that
		// first announcement is exactly the one a hibernating server leaves
		// behind for a survivor bot that took over a departing player.
		L4acEmitPlayerInfo(pEntity);
	}

	RETURN_META(MRES_IGNORED);
}

float L4ACPlugin::Hook_ProcessUsercmds(edict_t *player, bf_read *buf, int numcmds, int totalcmds,
	int dropped_packets, bool ignore, bool paused)
{
	double t0 = L4acQpc();
	// Cheapest place to observe client command rate / dropped packets without
	// decoding the usercmd bit stream.
	static unsigned long long batches = 0;
	batches++;

	int idx = L4acEdictIndex(player);
	if (batches <= 200)
	{
		L4AC_CONLOG("ProcessUsercmds[%llu] slot=%d numcmds=%d total=%d dropped=%d ignore=%d paused=%d",
			batches, idx, numcmds, totalcmds, dropped_packets, (int)ignore, (int)paused);
	}

	if (g_L4AC.shm.IsOpen())
	{
		char line[160];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "numcmds=%d total=%d dropped=%d", numcmds, totalcmds, dropped_packets);
		g_L4AC.shm.Write(L4AC_EV_USERCMD_BATCH, 0, L4acTick(), (idx >= 0) ? (uint32_t)idx : L4AC_SLOT_NONE, 0,
			line, (uint32_t)strlen(line));
	}

	// Decode the delta compressed commands and only report the ones the server
	// is about to run, i.e. cmds[0..numcmds-1].
	if (buf && !ignore && totalcmds > 0 && totalcmds < 63)
	{
		L4acUserCmd cmds[64];
		if (L4acDecodeUserCmds(buf, totalcmds, cmds))
		{
			int emit = (numcmds > 0) ? numcmds : 0;
			if (emit > totalcmds)
			{
				emit = totalcmds;
			}

			int order[64];
			L4acOrderUserCmds(cmds, emit, order);
			L4acEmitUserCmds(player, idx, emit, cmds, order, batches);
		}
	}

	L4acProfUserCmd(L4acQpc() - t0);

	RETURN_META_VALUE(MRES_IGNORED, 0.0f);
}

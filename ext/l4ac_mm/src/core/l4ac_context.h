// L4AC -- plugin-wide state shared by every module.
//
// One definition of every global the extension owns (interfaces, counters,
// rings, per-slot tables). Modules include this header and use `g_L4AC.xxx`
// instead of file-scope statics, so there is exactly one owner per value and
// the linker catches any accidental duplicate definition.
#pragma once

#include <stdint.h>
#include <windows.h>

#include <ISmmPlugin.h>
#include <eiface.h>
#include <icvar.h>
#include <igameevents.h>

#include "l4ac_shm.h"
#include "l4ac_cmd.h"
#include "l4ac_ban.h"

struct L4acContext
{
	// engine interfaces (set in L4ACPlugin::Load)
	IVEngineServer *engine = nullptr;
	ICvar *cvar = nullptr;
	IServerGameDLL *gamedll = nullptr;
	IServerGameClients *gameclients = nullptr;
	IGameEventManager2 *gameevents = nullptr;

	// lifetime / counters
	bool hooks_added = false;
	unsigned long long frames = 0;
	unsigned long long commands = 0;
	unsigned long long last_log_frame = 0;
	char mapname[64] = { 0 };
	uint32_t maxclients = 0;
	uint32_t player_count = 0;
	bool player_slot[256] = { false };
	DWORD ident_ms[256] = { 0 }; // last PLAYER_INFO emit per slot (throttle)

	// IPC: events out (shm), admin commands in (cmd), permanent blacklist
	L4acShm shm;
	L4acCmdQueue cmd;
	L4acBanList bans;

	// console commands we registered in Load
	bool cmds_registered = false;
};

extern L4acContext g_L4AC;

// PLUGIN_GLOBALVARS(): MetaMod only declares these in the plugin TU, so the
// extension defines them itself (see core/l4ac_context.cpp).
extern SourceHook::ISourceHook *g_SHPtr;
extern ISmmAPI *g_SMAPI;
extern ISmmPlugin *g_PLAPI;
extern PluginId g_PLID;

// Current server tick (0 before the engine fills CGlobalVars).
uint32_t L4acTick();

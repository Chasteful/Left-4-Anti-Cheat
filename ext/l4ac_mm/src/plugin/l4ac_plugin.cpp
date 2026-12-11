// L4AC -- plugin lifecycle (Load / Unload) plus plugin metadata.
//
// IMPORTANT: build against \sdks\metamod (commit 406383a, plugin API 17). Newer
// MetaMod releases (plugin API 18, KHook) are ABI incompatible with the loader
// this extension is compiled for.
#include "plugin/l4ac_plugin.h"

#include <windows.h>

#include "core/l4ac_context.h"
#include "core/l4ac_log.h"
#include "admin/l4ac_admin.h"
#include "enforcement/l4ac_enforcement.h"
#include "hooks/l4ac_hooks.h"
#include "server/l4ac_combat.h"
#include "server/l4ac_server.h"

static L4ACPlugin s_L4AC;

ISmmPlugin *L4acPluginInstance()
{
	return &s_L4AC;
}

bool L4ACPlugin::Load(PluginId id, ISmmAPI *ismm, char *error, size_t maxlen, bool late)
{
	// PLUGIN_SAVEVARS()
	g_SMAPI = ismm;
	g_SHPtr = static_cast<SourceHook::ISourceHook *>(ismm->MetaFactory(MMIFACE_SOURCEHOOK, nullptr, nullptr));
	g_PLAPI = this;
	g_PLID = id;

	// Log lives in <gamedir>\addons\l4ac\logs so an install is self-contained.
	L4acLogInit(ismm->GetBaseDir());

	int api_major = 0, api_minor = 0, plvers = 0, plmin = 0;
	ismm->GetApiVersions(api_major, api_minor, plvers, plmin);

	L4AC_Log("=================== L4AC Load ===================");
	L4AC_Log("mm api       : %d:%d  plugin api %d (min %d)", api_major, api_minor, plvers, plmin);
	L4AC_Log("source engine: %d", ismm->GetSourceEngineBuild());
	L4AC_Log("base dir     : %s", ismm->GetBaseDir());
	L4AC_Log("late load    : %d", (int)late);
	L4AC_Log("sourcehook   : %p", (void *)g_SHPtr);

	if (!g_SHPtr)
	{
		_snprintf_s(error, maxlen, _TRUNCATE, "could not get SourceHook pointer");
		return false;
	}

	// ---- interfaces ----
	int ret = 0;
	g_L4AC.engine = (IVEngineServer *)ismm->GetEngineFactory(false)(INTERFACEVERSION_VENGINESERVER, &ret);
	if (!g_L4AC.engine)
	{
		_snprintf_s(error, maxlen, _TRUNCATE, "could not get %s", INTERFACEVERSION_VENGINESERVER);
		L4AC_Log("FATAL: %s missing (ret=%d)", INTERFACEVERSION_VENGINESERVER, ret);
		return false;
	}

	g_L4AC.cvar = (ICvar *)ismm->GetEngineFactory(false)(CVAR_INTERFACE_VERSION, &ret);
	if (g_L4AC.cvar)
	{
		g_pCVar = g_L4AC.cvar;
	}

	g_L4AC.gamedll = (IServerGameDLL *)ismm->GetServerFactory(false)(INTERFACEVERSION_SERVERGAMEDLL, &ret);
	g_L4AC.gameclients = (IServerGameClients *)ismm->GetServerFactory(false)(INTERFACEVERSION_SERVERGAMECLIENTS, &ret);
	g_L4AC.gameevents = (IGameEventManager2 *)ismm->GetEngineFactory(false)(INTERFACEVERSION_GAMEEVENTSMANAGER2, &ret);

	L4AC_Log("engine=%p cvar=%p gamedll=%p gameclients=%p gameevents=%p",
		(void *)g_L4AC.engine, (void *)g_L4AC.cvar, (void *)g_L4AC.gamedll, (void *)g_L4AC.gameclients,
		(void *)g_L4AC.gameevents);

	// The hit gate is independent of shared memory (the ring may be refused), so
	// register as soon as the manager is available; ServerActivate retries.
	L4acEnsureGameEventHooks();

	if (!g_L4AC.gamedll || !g_L4AC.gameclients)
	{
		_snprintf_s(error, maxlen, _TRUNCATE, "could not get server interfaces");
		return false;
	}

	// do this as early as possible: the server hibernates on map start, long
	// before ServerActivate, and a hibernating server never runs GameFrame.
	L4acForceHibernateOff();

	// ---- shared memory ring for the Rust detection process ----
	if (g_L4AC.shm.Create())
	{
		g_L4AC.shm.UpdateServerInfo("", 0, 1.0f / 30.0f, 0, 0);
		g_L4AC.shm.Heartbeat();
		L4AC_CONLOG("shm created: name=%s capacity=%u pid=%lu", g_L4AC.shm.Name(), g_L4AC.shm.Capacity(),
			GetCurrentProcessId());
	}
	else if (g_L4AC.shm.Conflicted())
	{
		// Another dedicated server on this box is already publishing into the
		// single L4AC mapping, or a different protocol version owns the name.
		// Running without shared memory is safer than wiping the live ring.
		L4AC_CONLOG("shm REFUSED: %s is owned by another live producer (or an "
			"incompatible version); this server runs without the external detector",
			g_L4AC.shm.Name());
	}
	else
	{
		L4AC_CONLOG("shm CREATE FAILED err=%lu", GetLastError());
	}

	// ---- permanent blacklist + reverse command channel ----
	{
		char bansdir[MAX_PATH];
		char banspath[MAX_PATH];
		_snprintf_s(bansdir, sizeof(bansdir), _TRUNCATE, "%s\\addons\\l4ac", ismm->GetBaseDir());
		_snprintf_s(banspath, sizeof(banspath), _TRUNCATE, "%s\\addons\\l4ac\\bans.txt", ismm->GetBaseDir());
		CreateDirectoryA(bansdir, nullptr);
		L4acInitBans(banspath);
		L4AC_Log("blacklist: %s (%d entries)", L4acBanPath(), L4acBanCount());

		if (g_L4AC.cmd.Open())
		{
			L4AC_Log("command ring: %s attached", L4acCmdName());
		}
		else
		{
			L4AC_Log("command ring: %s not present yet (the detector creates it)", L4acCmdName());
		}

		L4acRegisterAdminCommands();
	}

	// ---- hooks ----
	L4acHookIds ids;
	L4acInstallHooks(this, &ids);

	// dump the live vtable so we can see whether the patch landed on the object the engine uses
	{
		void **vt = *(void ***)g_L4AC.gamedll;
		L4AC_Log("gamedll=%p vptr=%p  [0]=%p [1]=%p [2]=%p [3]=%p [4]=%p [5]=%p",
			(void *)g_L4AC.gamedll, (void *)vt,
			vt[0], vt[1], vt[2], vt[3], vt[4], vt[5]);

		HMODULE self = nullptr;
		GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
			(LPCSTR)&CreateInterface, &self);
		L4AC_Log("l4ac_mm.dll base=%p", (void *)self);
	}

	L4AC_CONLOG("loaded, hooks installed (GameFrame=%d ClientCommand=%d LevelInit=%d ServerActivate=%d)",
		ids.gameframe, ids.clientcommand, ids.levelinit, ids.serveractivate);

	return true;
}

bool L4ACPlugin::Unload(char *error, size_t maxlen)
{
	(void)error;
	(void)maxlen;

	L4acUnregisterAdminCommands();
	g_L4AC.cmd.Close();

	L4acRemoveGameEventHooks();
	L4acRemoveHooks(this);

	L4AC_CONLOG("unloaded after %llu frames / %llu client commands", g_L4AC.frames, g_L4AC.commands);
	// Tell a still-attached detector that this producer is gone, so it closes
	// every session instead of treating the last ring contents as live.
	g_L4AC.shm.Shutdown();
	g_L4AC.shm.Close();
	return true;
}

void L4ACPlugin::AllPluginsLoaded()
{
	L4AC_CONLOG("AllPluginsLoaded, %llu frames so far", g_L4AC.frames);
}

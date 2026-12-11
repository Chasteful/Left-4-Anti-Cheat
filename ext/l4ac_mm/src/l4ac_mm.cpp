// L4AC - M0/M1 MetaMod:Source extension (pre-KHook ABI, MM 2.0.0-git1345).
//
// Verified working on 2026-11-28 with MM 2.0.0-git1345 + SM 1.13.0-git7498.
//
// What it does:
//   * grabs the server interfaces (engine, cvar, game dll, game clients)
//   * installs SourceHook hooks on the GameFrame / ClientCommand / client
//     lifecycle / usercmd entry points and records raw events
//   * publishes those events on a named shared memory ring that the Rust
//     detection process (rust/l4ac) consumes
//   * forces the two hidden hibernation cvars off, otherwise an empty L4D2
//     server never runs GameFrame at all and every per-frame rule would be dead
//
// IMPORTANT: build against \sdks\metamod (commit 406383a, plugin API 17). The
// newer plugin API 18 (KHook) is ABI incompatible with MM 2.0.0-git1345: the
// plugin is rejected ("Plugin requires newer Metamod version (18 > 17)") and
// faking GetApiVersion() then calls the wrong ISmmAPI vtable slots and kills
// the server.
//
// PLUGIN_EXPOSE is not usable with this toolchain, so the plugin interface is
// exported by hand: the ISmmPlugin object lives in plugin/l4ac_plugin.cpp and
// the MM globals (g_SHPtr/g_SMAPI/g_PLAPI/g_PLID) are defined manually in
// core/l4ac_context.cpp -- exactly what PLUGIN_GLOBALVARS()/PLUGIN_SAVEVARS()
// would expand to.
//
// Module map (ext/l4ac_mm/src):
//   core/        shared plugin state, file logger, QPC frame profiler
//   server/      server interfaces: client identity/eye, combat gate, hibernation
//   detection/   usercmd capture (raw events only, no judgement)
//   enforcement/ kick / ban / blacklist / reverse command channel
//   admin/       in-server console commands
//   hooks/       SourceHook installation + the hook callbacks
//   plugin/      the ISmmPlugin object (Load / Unload)
#include <string.h>

#include "plugin/l4ac_plugin.h"

// ---------------------------------------------------------------------------
// hand-written interface export (PLUGIN_EXPOSE workaround)
// ---------------------------------------------------------------------------

extern "C" __declspec(dllexport) void *CreateInterface(const char *name, int *code)
{
	if (name && !strcmp(name, METAMOD_PLAPI_NAME))
	{
		return static_cast<void *>(L4acPluginInstance());
	}
	if (code)
	{
		*code = 0;
	}
	return nullptr;
}

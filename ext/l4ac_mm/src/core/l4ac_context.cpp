// L4AC -- single definition point for the MetaMod plugin globals.
#include "core/l4ac_context.h"

SourceHook::ISourceHook *g_SHPtr = nullptr;
ISmmAPI *g_SMAPI = nullptr;
ISmmPlugin *g_PLAPI = nullptr;
PluginId g_PLID = 0;

L4acContext g_L4AC;

uint32_t L4acTick()
{
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	return gv ? (uint32_t)gv->tickcount : 0;
}

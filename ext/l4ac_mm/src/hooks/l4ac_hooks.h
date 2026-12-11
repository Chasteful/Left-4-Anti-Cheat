// L4AC -- SourceHook installation and the hook callbacks themselves.
#pragma once

class L4ACPlugin;

// Hook ids returned by SH_ADD_HOOK_MEMFUNC; 0 means the hook failed to add.
struct L4acHookIds
{
	int gameframe = 0;
	int clientcommand = 0;
	int levelinit = 0;
	int serveractivate = 0;
	int preclientupdate = 0;
	int clientconnect = 0;
	int clientdisconnect = 0;
	int putinserver = 0;
	int processusercmds = 0;
};

// Install all nine hooks on g_L4AC.gamedll / g_L4AC.gameclients.
bool L4acInstallHooks(L4ACPlugin *plugin, L4acHookIds *ids);

// Remove the hooks if they were added.
void L4acRemoveHooks(L4ACPlugin *plugin);

// L4AC -- the MetaMod plugin object.
//
// Declared by hand (not PLUGIN_EXPOSE) because that macro is not usable with
// this toolchain; l4ac_mm.cpp exports the single instance through the
// hand-written CreateInterface().
#pragma once

#include <stddef.h>

#include <ISmmPlugin.h>
#include <eiface.h>

class CCommand;
class bf_read;
struct edict_t;

class L4ACPlugin : public ISmmPlugin
{
public:
	bool Load(PluginId id, ISmmAPI *ismm, char *error, size_t maxlen, bool late) override;
	bool Unload(char *error, size_t maxlen) override;
	void AllPluginsLoaded() override;

	void Hook_GameFrame(bool simulating);
	void Hook_ClientCommand(edict_t *pEntity, const CCommand &args);
	bool Hook_LevelInit(char const *map, char const *ents, char const *old, char const *land, bool load, bool bg);
	void Hook_ServerActivate(edict_t *edicts, int count, int maxclients);
	void Hook_PreClientUpdate(bool simulating);
	bool Hook_ClientConnect(edict_t *pEntity, const char *pszName, const char *pszAddress, char *reject, int maxrejectlen);
	void Hook_ClientDisconnect(edict_t *pEntity);
	void Hook_ClientPutInServer(edict_t *pEntity, char const *playername);
	float Hook_ProcessUsercmds(edict_t *player, bf_read *buf, int numcmds, int totalcmds, int dropped_packets, bool ignore, bool paused);

	// metadata
	const char *GetAuthor() override { return "L4AC"; }
	const char *GetName() override { return "L4AC Core"; }
	const char *GetDescription() override { return "Server side anti-cheat core"; }
	const char *GetURL() override { return ""; }
	const char *GetLicense() override { return "proprietary"; }
	const char *GetVersion() override { return "0.0.1"; }
	const char *GetDate() override { return __DATE__; }
	const char *GetLogTag() override { return "L4AC"; }
};

// The single plugin instance exported through CreateInterface().
ISmmPlugin *L4acPluginInstance();

// Hand-written interface export (defined in l4ac_mm.cpp). Load() resolves the
// module base through it, so it is declared here for every module that needs
// the symbol.
extern "C" void *CreateInterface(const char *name, int *code);

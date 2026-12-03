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
// IMPORTANT: build against \sdks\mm1345 (commit 406383a, plugin API
// 17). The newer \sdks\mm (plugin API 18, KHook) is ABI incompatible
// with MM 2.0.0-git1345: the plugin is rejected ("Plugin requires newer Metamod
// version (18 > 17)") and faking GetApiVersion() then calls the wrong ISmmAPI
// vtable slots and kills the server.
//
// PLUGIN_EXPOSE is not usable with this toolchain (see HANDOFF section 7), so the
// plugin interface is exported by hand and the MM globals are defined manually -
// exactly what PLUGIN_GLOBALVARS()/PLUGIN_SAVEVARS() would expand to.

#include <stdio.h>
#include <stdarg.h>
#include <windows.h>

#include <ISmmPlugin.h>
#include <cdll_int.h> // player_info_t (name / xuid)
#include <eiface.h>
#include <icvar.h>
#include <PlayerState.h> // CPlayerState::v_angle
#include <inetchannel.h> // INetChannel::GetMsgHandler
#include <iclient.h>     // IClient::Disconnect
#include <tier1/bitbuf.h>

#include "l4ac_shm.h"
#include "usercmd_read.h"
#include "l4ac_cmd.h"
#include "l4ac_ban.h"

// ---------------------------------------------------------------------------
// logging
// ---------------------------------------------------------------------------

static char g_logpath[MAX_PATH] = { 0 };

// defined at the bottom, referenced when dumping the module base
extern "C" __declspec(dllexport) void *CreateInterface(const char *name, int *code);

static void L4AC_Log(const char *fmt, ...)
{
	char buf[2048];
	va_list ap;
	va_start(ap, fmt);
	_vsnprintf_s(buf, sizeof(buf), _TRUNCATE, fmt, ap);
	va_end(ap);

	if (!g_logpath[0])
	{
		return;
	}

	FILE *fp = nullptr;
	if (fopen_s(&fp, g_logpath, "a") == 0 && fp)
	{
		SYSTEMTIME st;
		GetLocalTime(&st);
		fprintf(fp, "[%02d:%02d:%02d.%03d] %s\n", st.wHour, st.wMinute, st.wSecond, st.wMilliseconds, buf);
		fclose(fp);
	}
}

// write to our log file and to the server console
static void L4AC_CONLOG(const char *fmt, ...)
{
	char buf[2048];
	va_list ap;
	va_start(ap, fmt);
	_vsnprintf_s(buf, sizeof(buf), _TRUNCATE, fmt, ap);
	va_end(ap);

	L4AC_Log("%s", buf);
}

// ---------------------------------------------------------------------------
// frame profiler
//
// Added 2026-11-28 after a user reported 1-3 fps with the plugin installed. Every
// hook body is timed with QPC and averaged over 300 frames; the numbers go to the
// log (and are cheap: one timestamp per section, no allocation).
// ---------------------------------------------------------------------------

static LARGE_INTEGER g_prof_freq = { 0 };
static double g_prof_frame_ms = 0.0;
static double g_prof_eye_ms = 0.0;
static double g_prof_poll_ms = 0.0;
static double g_prof_cmd_ms = 0.0;
static double g_prof_uc_ms = 0.0;
static double g_prof_uc_max_ms = 0.0;
static unsigned long long g_prof_n = 0;

static double L4acQpc(void)
{
	if (g_prof_freq.QuadPart == 0)
	{
		QueryPerformanceFrequency(&g_prof_freq);
		if (g_prof_freq.QuadPart == 0)
		{
			g_prof_freq.QuadPart = 1;
		}
	}
	LARGE_INTEGER c;
	QueryPerformanceCounter(&c);
	return (double)c.QuadPart * 1000.0 / (double)g_prof_freq.QuadPart;
}

static void L4acProfFlush(void)
{
	if (g_prof_n == 0)
	{
		return;
	}
	double n = (double)g_prof_n;
	L4AC_Log("prof n=%llu frame=%.3fms eye=%.3fms poll=%.3fms clientcmd=%.3fms usercmds=%.3fms (max %.3f)",
		g_prof_n, g_prof_frame_ms / n, g_prof_eye_ms / n, g_prof_poll_ms / n,
		g_prof_cmd_ms / n, g_prof_uc_ms / n, g_prof_uc_max_ms);
	g_prof_frame_ms = g_prof_eye_ms = g_prof_poll_ms = g_prof_cmd_ms = g_prof_uc_ms = 0.0;
	g_prof_uc_max_ms = 0.0;
	g_prof_n = 0;
}

// ---------------------------------------------------------------------------
// plugin globals (normally emitted by PLUGIN_GLOBALVARS/PLUGIN_EXPOSE)
// ---------------------------------------------------------------------------

SourceHook::ISourceHook *g_SHPtr = nullptr;
ISmmAPI *g_SMAPI = nullptr;
ISmmPlugin *g_PLAPI = nullptr;
PluginId g_PLID = 0;

static IVEngineServer *g_engine = nullptr;
static ICvar *g_cvar = nullptr;
static IServerGameDLL *g_gamedll = nullptr;
static IServerGameClients *g_gameclients = nullptr;

static bool g_hooks_added = false;
static unsigned long long g_frames = 0;
static unsigned long long g_commands = 0;
static unsigned long long g_last_log_frame = 0;
static char g_mapname[64] = { 0 };
static uint32_t g_maxclients = 0;
static uint32_t g_player_count = 0;
static bool g_player_slot[256] = { false };
static DWORD g_ident_ms[256] = { 0 }; // last PLAYER_INFO emit per slot (throttle)
static L4acShm g_shm;
static L4acCmdQueue g_cmd;   // reverse channel: Rust -> us
static L4acBanList g_bans;   // permanent SteamID blacklist
static bool g_cmds_registered = false;
static unsigned long long g_kicks = 0;
static unsigned long long g_bans_applied = 0;

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

static uint32_t L4acTick()
{
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	return gv ? (uint32_t)gv->tickcount : 0;
}

static int L4acEdictIndex(edict_t *pEntity)
{
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	if (!pEntity || !gv || !gv->pEdicts)
	{
		return -1;
	}
	return (int)(pEntity - gv->pEdicts);
}

// SteamID64 of a client (0 for bots / not yet authenticated). L4D2 fills
// player_info_t.xuid in cdll_int.h; the guid string is kept as a fallback so a
// ledger entry always has something stable to key on.
static uint64_t L4acSteamID(edict_t *pEntity)
{
	if (!g_engine || !pEntity)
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
	if (g_engine->GetPlayerInfo(idx, &pi) && pi.xuid != 0)
	{
		return pi.xuid;
	}

	// At ClientConnect the player_info_t is not filled in yet, but the engine
	// already knows the authenticated SteamID string ("STEAM_1:0:12345").
	const char *nid = g_engine->GetPlayerNetworkIDString(pEntity);
	unsigned long long sid = 0;
	if (nid && L4acParseSteamID(nid, &sid))
	{
		return (uint64_t)sid;
	}
	return 0;
}

static const char *L4acPlayerName(edict_t *pEntity, char *buf, size_t buflen)
{
	buf[0] = '\0';
	if (!g_engine || !pEntity)
	{
		return buf;
	}
	int idx = L4acEdictIndex(pEntity);
	if (idx <= 0)
	{
		return buf;
	}
	player_info_t pi;
	if (g_engine->GetPlayerInfo(idx, &pi))
	{
		_snprintf_s(buf, buflen, _TRUNCATE, "%s", pi.name);
	}
	return buf;
}

// Names/steamids are only known once the engine has filled player_info_t, and a
// detector restart mid-round would otherwise stay nameless until the next
// reconnect -- so re-emit the identity, throttled to once per 5 s per slot.
static void L4acEmitPlayerInfo(edict_t *pEntity)
{
	if (!g_shm.IsOpen() || !pEntity)
	{
		return;
	}
	int idx = L4acEdictIndex(pEntity);
	if (idx <= 0 || idx >= 256)
	{
		return;
	}
	DWORD now = GetTickCount();
	if (g_ident_ms[idx] != 0 && now - g_ident_ms[idx] < 5000)
	{
		return;
	}
	char nm[64];
	L4acPlayerName(pEntity, nm, sizeof(nm));
	if (nm[0] == '\0')
	{
		return; // not fully in game yet; the next command retries
	}
	g_ident_ms[idx] = now;
	uint64_t sid = L4acSteamID(pEntity);
	char line[192];
	_snprintf_s(line, sizeof(line), _TRUNCATE, "name=%s sid=%llu", nm, (unsigned long long)sid);
	g_shm.Write(L4AC_EV_PLAYER_INFO, 0, L4acTick(), (uint32_t)idx, sid, line, (uint32_t)strlen(line));
}

// Eye origin + the angles the server actually holds for each player, sampled at
// 5 Hz (every 6th frame). ClientEarPosition and CPlayerState come straight from
// IServerGameClients, so this needs no knowledge of CBaseEntity's layout.
static void EmitEyeSnapshot(void)
{
	if (!g_engine || !g_gameclients || !g_shm.IsOpen() || g_maxclients == 0)
	{
		return;
	}
	// 5 Hz is plenty for a teleport check and keeps the ring cheap.
	if ((g_frames % 6) != 0)
	{
		return;
	}
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	if (!gv || !gv->pEdicts)
	{
		return;
	}
	for (int i = 1; i <= (int)g_maxclients; i++)
	{
		edict_t *e = &gv->pEdicts[i];
		if (!e || e->IsFree())
		{
			continue;
		}
		CPlayerState *ps = g_gameclients->GetPlayerState(e);
		if (!ps)
		{
			continue;
		}
		Vector ear(0.0f, 0.0f, 0.0f);
		g_gameclients->ClientEarPosition(e, &ear);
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
		if (g_engine->GetPlayerInfo(i, &pi) && pi.fakeplayer)
		{
			fake = 1;
		}
		char line[176];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "eye=%.1f,%.1f,%.1f va=%.1f,%.1f,%.1f bot=%d",
			ear.x, ear.y, ear.z, va.x, va.y, va.z, fake);
		g_shm.Write(L4AC_EV_PLAYER_EYE, 0, L4acTick(), (uint32_t)i, L4acSteamID(e), line, (uint32_t)strlen(line));
	}
}

// L4D2 boots an empty server straight into hibernation ("Server is hibernating"),
// which stops the GameFrame loop entirely. These are hidden cvars: they are not
// registered as normal commands but ICvar::FindVar can still reach them.
static void ForceHibernateOff()
{
	if (!g_cvar)
	{
		return;
	}

	const char *names[] = { "sv_hibernate_when_empty", "sv_hibernate_ms" };
	for (int i = 0; i < 2; i++)
	{
		ConVar *cv = g_cvar->FindVar(names[i]);
		if (!cv)
		{
			L4AC_CONLOG("hibernate cvar %s NOT FOUND", names[i]);
			continue;
		}
		int old = cv->GetInt();
		cv->SetValue(0);
		L4AC_CONLOG("hibernate cvar %s: %d -> %d", names[i], old, cv->GetInt());
	}
}

// ---------------------------------------------------------------------------
// enforcement: kick / permanent SteamID blacklist
// ---------------------------------------------------------------------------

// Shown in the server's kick message (and therefore on the client's screen).
// Deliberately generic: the player must not learn which check fired.
static char g_kick_notice[64] = "L4AC";

static edict_t *L4acEdictForSlot(int slot)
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

static int L4acSlotForUserID(int userid)
{
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	if (!gv || !gv->pEdicts || userid <= 0)
	{
		return -1;
	}
	int max = (int)g_maxclients;
	if (max <= 0 || max > gv->maxClients)
	{
		max = gv->maxClients;
	}
	for (int i = 1; i <= max; i++)
	{
		edict_t *e = &gv->pEdicts[i];
		if (e->IsFree())
		{
			continue;
		}
		if (g_engine->GetPlayerUserId(e) == userid)
		{
			return i;
		}
	}
	return -1;
}

// A kick is visible in chat ("Kicked by Console: L4AC") but the reason only
// goes to our log / evidence file, so a cheater cannot tune against the rules.
static bool L4acKickSlot(int slot, const char *reason, const char *source,
	const char *message = nullptr)
{
	edict_t *e = L4acEdictForSlot(slot);
	if (!e)
	{
		L4AC_Log("kick slot=%d: not connected", slot);
		return false;
	}

	int userid = g_engine->GetPlayerUserId(e);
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
	if (INetChannelInfo *nci = g_engine->GetPlayerNetInfo(slot))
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
		g_engine->ServerCommand(cmd);
	}

	g_kicks++;
	L4AC_Log("kick slot=%d userid=%d src=%s reason=%s notice=\"%s\"", slot, userid, source,
		reason ? reason : "", notice);

	if (g_shm.IsOpen())
	{
		char line[192];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "slot=%d userid=%d src=%s reason=%s", slot, userid,
			source ? source : "", reason ? reason : "");
		g_shm.Write(L4AC_EV_LOG, 0, L4acTick(), (uint32_t)slot, L4acSteamID(e), line, (uint32_t)strlen(line));
	}
	return true;
}

static void L4acKickSteamID(uint64_t sid, const char *reason, const char *source)
{
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	if (!gv || !gv->pEdicts || sid == 0)
	{
		return;
	}
	for (int i = 1; i <= (int)g_maxclients && i < 256; i++)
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

static bool L4acBanSteamID(uint64_t sid, const char *reason, const char *source)
{
	if (sid == 0)
	{
		return false;
	}
	char s2[L4AC_STEAM2_LEN];
	L4acSteam64To2(sid, s2, sizeof(s2));

	g_bans.Add(sid, reason);
	g_bans_applied++;

	L4AC_Log("ban %s (%llu) src=%s reason=%s (blacklist now %d)",
		s2[0] ? s2 : "?", (unsigned long long)sid, source, reason ? reason : "", g_bans.Count());

	if (g_shm.IsOpen())
	{
		char line[192];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "ban sid=%s src=%s reason=%s", s2[0] ? s2 : "?",
			source ? source : "", reason ? reason : "");
		g_shm.Write(L4AC_EV_LOG, 0, L4acTick(), L4AC_SLOT_NONE, sid, line, (uint32_t)strlen(line));
	}

	L4acKickSteamID(sid, reason, "ban");
	return true;
}

// ClientConnect is the cheapest place to refuse a banned player: no entity is
// spawned, no snapshot is sent.  Returns the rejection text, or nullptr.
static const char *L4acRejectReason(edict_t *pEntity)
{
	if (!g_bans.Count() || !pEntity)
	{
		return nullptr;
	}
	uint64_t sid = L4acSteamID(pEntity);
	if (sid == 0)
	{
		return nullptr; // not authenticated yet; ClientPutInServer re-checks
	}
	if (!g_bans.Contains(sid))
	{
		return nullptr;
	}
	L4AC_Log("rejecting banned client slot=%d sid=%llu reason=%s", L4acEdictIndex(pEntity),
		(unsigned long long)sid, g_bans.ReasonFor(sid));
	return "You are banned from this server";
}

// ---------------------------------------------------------------------------
// reverse command channel (written by the Rust detection process)
// ---------------------------------------------------------------------------

//   notice <text>              -- set the generic kick message
//   kick <slot> <reason...>    -- kick one player
//   ban <steamid> <reason...>  -- blacklist (and kick if online)
//   unban <steamid>            -- remove from the blacklist
//   reload                     -- re-read bans.txt from disk
//   ping                       -- liveness probe, logged only
static void L4acHandleCommand(char *line)
{
	while (*line == ' ' || *line == '\t')
	{
		line++;
	}
	if (*line == '\0')
	{
		return;
	}

	char *verb = line;
	char *rest = strchr(line, ' ');
	if (rest)
	{
		*rest = '\0';
		rest++;
		while (*rest == ' ')
		{
			rest++;
		}
	}
	else
	{
		rest = line + strlen(line);
	}

	if (_stricmp(verb, "notice") == 0)
	{
		_snprintf_s(g_kick_notice, sizeof(g_kick_notice), _TRUNCATE, "%s", rest);
		if (g_kick_notice[0] == '\0')
		{
			_snprintf_s(g_kick_notice, sizeof(g_kick_notice), _TRUNCATE, "%s", "L4AC");
		}
		L4AC_Log("command: notice set to \"%s\"", g_kick_notice);
	}
	else if (_stricmp(verb, "kick") == 0)
	{
		int slot = atoi(rest);
		char *reason = strchr(rest, ' ');
		L4acKickSlot(slot, reason ? reason + 1 : "", "engine");
	}
	else if (_stricmp(verb, "kickmsg") == 0)
	{
		// kick with an explicit client-visible message (notice_reason = true)
		int slot = atoi(rest);
		char *msg = strchr(rest, ' ');
		L4AC_Log("command: kickmsg slot=%d msg=\"%s\"", slot, msg ? msg + 1 : "");
		L4acKickSlot(slot, "", "engine", msg ? msg + 1 : nullptr);
	}
	else if (_stricmp(verb, "ban") == 0)
	{
		char *sp = strchr(rest, ' ');
		if (sp)
		{
			*sp = '\0';
		}
		unsigned long long sid = 0;
		if (L4acParseSteamID(rest, &sid))
		{
			L4acBanSteamID(sid, sp ? sp + 1 : "", "engine");
		}
		else
		{
			L4AC_Log("command: ban with bad steamid \"%s\"", rest);
		}
	}
	else if (_stricmp(verb, "unban") == 0)
	{
		unsigned long long sid = 0;
		if (L4acParseSteamID(rest, &sid))
		{
			bool ok = g_bans.Remove(sid);
			L4AC_Log("command: unban %llu -> %s (blacklist now %d)", sid, ok ? "removed" : "not present",
				g_bans.Count());
		}
	}
	else if (_stricmp(verb, "reload") == 0)
	{
		g_bans.Load();
		L4AC_Log("command: reloaded %s (%d entries)", g_bans.Path(), g_bans.Count());
	}
	else if (_stricmp(verb, "ping") == 0)
	{
		L4AC_Log("command: ping");
	}
	else if (_stricmp(verb, "raw") == 0)
	{
		// escape hatch for debugging: run an arbitrary server command
		L4AC_Log("command: raw \"%s\"", rest);
		if (g_engine && rest[0])
		{
			g_engine->ServerCommand(rest);
		}
	}
	else
	{
		L4AC_Log("command: unknown verb \"%s\"", verb);
	}
}

static void L4acPollCommands(int budget)
{
	if (!g_cmd.IsOpen())
	{
		// the detector usually starts after the server: retry at ~1 Hz so the
		// channel comes alive without a server restart
		if ((g_frames % 30) == 0)
		{
			g_cmd.Open();
			L4AC_Log("command ring: open=%d", g_cmd.IsOpen() ? 1 : 0);
		}
		if (!g_cmd.IsOpen())
		{
			return;
		}
	}
	char line[1088];
	for (int i = 0; i < budget; i++)
	{
		if (!g_cmd.Poll(line, sizeof(line)))
		{
			break;
		}
		L4acHandleCommand(line);
	}
}

// ---------------------------------------------------------------------------
// in-server console commands (admin use; the detection process uses the ring)
// ---------------------------------------------------------------------------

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
	bool ok = g_bans.Remove(sid);
	L4AC_Log("mac_unban %llu -> %s (blacklist now %d)", sid, ok ? "removed" : "not present", g_bans.Count());
}

static void Cmd_L4acBans(const CCommand &args)
{
	(void)args;
	L4AC_Log("l4ac_bans: %d entr%s in %s", g_bans.Count(), g_bans.Count() == 1 ? "y" : "ies", g_bans.Path());
	CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
	for (int i = 1; i <= (int)g_maxclients && gv && gv->pEdicts; i++)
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
		L4AC_Log("l4ac_bans: slot=%d userid=%d %s", i, g_engine->GetPlayerUserId(e), s2);
	}
}

static ConCommand s_cmd_kickid("mac_kickid", Cmd_L4acKickid, "L4AC: kick a player by userid", 0);
static ConCommand s_cmd_banid("l4ac_banid", Cmd_L4acBanid, "L4AC: ban a player's SteamID", 0);
static ConCommand s_cmd_unban("mac_unban", Cmd_L4acUnban, "L4AC: remove a SteamID from the blacklist", 0);
static ConCommand s_cmd_bans("l4ac_bans", Cmd_L4acBans, "L4AC: list the blacklist / connected SteamIDs", 0);

// ---------------------------------------------------------------------------
// hooks
// ---------------------------------------------------------------------------

SH_DECL_HOOK1_void(IServerGameDLL, GameFrame, SH_NOATTRIB, 0, bool);
SH_DECL_HOOK2_void(IServerGameClients, ClientCommand, SH_NOATTRIB, 0, edict_t *, const CCommand &);
SH_DECL_HOOK6(IServerGameDLL, LevelInit, SH_NOATTRIB, 0, bool, char const *, char const *, char const *, char const *, bool, bool);
SH_DECL_HOOK3_void(IServerGameDLL, ServerActivate, SH_NOATTRIB, 0, edict_t *, int, int);
SH_DECL_HOOK1_void(IServerGameDLL, PreClientUpdate, SH_NOATTRIB, 0, bool);
SH_DECL_HOOK5(IServerGameClients, ClientConnect, SH_NOATTRIB, 0, bool, edict_t *, const char *, const char *, char *, int);
SH_DECL_HOOK1_void(IServerGameClients, ClientDisconnect, SH_NOATTRIB, 0, edict_t *);
SH_DECL_HOOK2_void(IServerGameClients, ClientPutInServer, SH_NOATTRIB, 0, edict_t *, char const *);
SH_DECL_HOOK7(IServerGameClients, ProcessUsercmds, SH_NOATTRIB, 0, float, edict_t *, bf_read *, int, int, int, bool, bool);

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

static L4ACPlugin s_L4AC;

// ---------------------------------------------------------------------------
// Load / Unload
// ---------------------------------------------------------------------------

bool L4ACPlugin::Load(PluginId id, ISmmAPI *ismm, char *error, size_t maxlen, bool late)
{
	// PLUGIN_SAVEVARS()
	g_SMAPI = ismm;
	g_SHPtr = static_cast<SourceHook::ISourceHook *>(ismm->MetaFactory(MMIFACE_SOURCEHOOK, nullptr, nullptr));
	g_PLAPI = this;
	g_PLID = id;

	// Log lives in <gamedir>\addons\l4ac\logs so an install is self-contained.
	// Falls back to the process working directory if the addon tree is read-only.
	{
		char logdir[MAX_PATH];
		_snprintf_s(logdir, sizeof(logdir), _TRUNCATE, "%s\\addons\\l4ac\\logs", ismm->GetBaseDir());
		CreateDirectoryA(logdir, nullptr);
		_snprintf_s(g_logpath, sizeof(g_logpath), _TRUNCATE, "%s\\l4ac_mm.log", logdir);
	}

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
	g_engine = (IVEngineServer *)ismm->GetEngineFactory(false)(INTERFACEVERSION_VENGINESERVER, &ret);
	if (!g_engine)
	{
		_snprintf_s(error, maxlen, _TRUNCATE, "could not get %s", INTERFACEVERSION_VENGINESERVER);
		L4AC_Log("FATAL: %s missing (ret=%d)", INTERFACEVERSION_VENGINESERVER, ret);
		return false;
	}

	g_cvar = (ICvar *)ismm->GetEngineFactory(false)(CVAR_INTERFACE_VERSION, &ret);
	if (g_cvar)
	{
		g_pCVar = g_cvar;
	}

	g_gamedll = (IServerGameDLL *)ismm->GetServerFactory(false)(INTERFACEVERSION_SERVERGAMEDLL, &ret);
	g_gameclients = (IServerGameClients *)ismm->GetServerFactory(false)(INTERFACEVERSION_SERVERGAMECLIENTS, &ret);

	L4AC_Log("engine=%p cvar=%p gamedll=%p gameclients=%p",
		(void *)g_engine, (void *)g_cvar, (void *)g_gamedll, (void *)g_gameclients);

	if (!g_gamedll || !g_gameclients)
	{
		_snprintf_s(error, maxlen, _TRUNCATE, "could not get server interfaces");
		return false;
	}

	// do this as early as possible: the server hibernates on map start, long
	// before ServerActivate, and a hibernating server never runs GameFrame.
	ForceHibernateOff();

	// ---- shared memory ring for the Rust detection process ----
	if (g_shm.Create())
	{
		g_shm.UpdateServerInfo("", 0, 1.0f / 30.0f, 0, 0);
		g_shm.Heartbeat();
		L4AC_CONLOG("shm created: name=%s capacity=%u pid=%lu", g_shm.Name(), g_shm.Capacity(), GetCurrentProcessId());
	}
	else if (g_shm.Conflicted())
	{
		// Another dedicated server on this box is already publishing into the
		// single L4AC mapping, or a different protocol version owns the name.
		// Running without shared memory is safer than wiping the live ring.
		L4AC_CONLOG("shm REFUSED: %s is owned by another live producer (or an "
			"incompatible version); this server runs without the external detector",
			g_shm.Name());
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
		g_bans.SetPath(banspath);
		g_bans.Load();
		L4AC_Log("blacklist: %s (%d entries)", g_bans.Path(), g_bans.Count());

		if (g_cmd.Open())
		{
			L4AC_Log("command ring: %s attached", L4acCmdName());
		}
		else
		{
			L4AC_Log("command ring: %s not present yet (the detector creates it)", L4acCmdName());
		}

		if (g_cvar)
		{
			g_cvar->RegisterConCommand(&s_cmd_kickid);
			g_cvar->RegisterConCommand(&s_cmd_banid);
			g_cvar->RegisterConCommand(&s_cmd_unban);
			g_cvar->RegisterConCommand(&s_cmd_bans);
			g_cmds_registered = true;
			L4AC_Log("console commands: mac_kickid l4ac_banid mac_unban l4ac_bans");
		}
	}

	// ---- hooks ----
	int h1 = SH_ADD_HOOK_MEMFUNC(IServerGameDLL, GameFrame, g_gamedll, this, &L4ACPlugin::Hook_GameFrame, true);
	int h2 = SH_ADD_HOOK_MEMFUNC(IServerGameClients, ClientCommand, g_gameclients, this, &L4ACPlugin::Hook_ClientCommand, false);
	int h3 = SH_ADD_HOOK_MEMFUNC(IServerGameDLL, LevelInit, g_gamedll, this, &L4ACPlugin::Hook_LevelInit, true);
	int h4 = SH_ADD_HOOK_MEMFUNC(IServerGameDLL, ServerActivate, g_gamedll, this, &L4ACPlugin::Hook_ServerActivate, true);
	int h5 = SH_ADD_HOOK_MEMFUNC(IServerGameDLL, PreClientUpdate, g_gamedll, this, &L4ACPlugin::Hook_PreClientUpdate, true);
	int h6 = SH_ADD_HOOK_MEMFUNC(IServerGameClients, ClientConnect, g_gameclients, this, &L4ACPlugin::Hook_ClientConnect, false);
	int h7 = SH_ADD_HOOK_MEMFUNC(IServerGameClients, ClientDisconnect, g_gameclients, this, &L4ACPlugin::Hook_ClientDisconnect, false);
	int h8 = SH_ADD_HOOK_MEMFUNC(IServerGameClients, ClientPutInServer, g_gameclients, this, &L4ACPlugin::Hook_ClientPutInServer, false);
	int h9 = SH_ADD_HOOK_MEMFUNC(IServerGameClients, ProcessUsercmds, g_gameclients, this, &L4ACPlugin::Hook_ProcessUsercmds, false);
	g_hooks_added = true;

	L4AC_Log("hook add: GameFrame=%d ClientCommand=%d LevelInit=%d ServerActivate=%d PreClientUpdate=%d "
		"ClientConnect=%d ClientDisconnect=%d PutInServer=%d ProcessUsercmds=%d (ids 0=fail)",
		h1, h2, h3, h4, h5, h6, h7, h8, h9);

	// dump the live vtable so we can see whether the patch landed on the object the engine uses
	{
		void **vt = *(void ***)g_gamedll;
		L4AC_Log("gamedll=%p vptr=%p  [0]=%p [1]=%p [2]=%p [3]=%p [4]=%p [5]=%p",
			(void *)g_gamedll, (void *)vt,
			vt[0], vt[1], vt[2], vt[3], vt[4], vt[5]);

		HMODULE self = nullptr;
		GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
			(LPCSTR)&CreateInterface, &self);
		L4AC_Log("l4ac_mm.dll base=%p", (void *)self);
	}

	L4AC_CONLOG("loaded, hooks installed (GameFrame=%d ClientCommand=%d LevelInit=%d ServerActivate=%d)",
		h1, h2, h3, h4);

	return true;
}

bool L4ACPlugin::Unload(char *error, size_t maxlen)
{
	if (g_cmds_registered && g_cvar)
	{
		g_cvar->UnregisterConCommand(&s_cmd_kickid);
		g_cvar->UnregisterConCommand(&s_cmd_banid);
		g_cvar->UnregisterConCommand(&s_cmd_unban);
		g_cvar->UnregisterConCommand(&s_cmd_bans);
		g_cmds_registered = false;
	}
	g_cmd.Close();

	if (g_hooks_added)
	{
		SH_REMOVE_HOOK_MEMFUNC(IServerGameClients, ProcessUsercmds, g_gameclients, this, &L4ACPlugin::Hook_ProcessUsercmds, false);
		SH_REMOVE_HOOK_MEMFUNC(IServerGameClients, ClientPutInServer, g_gameclients, this, &L4ACPlugin::Hook_ClientPutInServer, false);
		SH_REMOVE_HOOK_MEMFUNC(IServerGameClients, ClientDisconnect, g_gameclients, this, &L4ACPlugin::Hook_ClientDisconnect, false);
		SH_REMOVE_HOOK_MEMFUNC(IServerGameClients, ClientConnect, g_gameclients, this, &L4ACPlugin::Hook_ClientConnect, false);
		SH_REMOVE_HOOK_MEMFUNC(IServerGameDLL, PreClientUpdate, g_gamedll, this, &L4ACPlugin::Hook_PreClientUpdate, true);
		SH_REMOVE_HOOK_MEMFUNC(IServerGameDLL, ServerActivate, g_gamedll, this, &L4ACPlugin::Hook_ServerActivate, true);
		SH_REMOVE_HOOK_MEMFUNC(IServerGameDLL, LevelInit, g_gamedll, this, &L4ACPlugin::Hook_LevelInit, true);
		SH_REMOVE_HOOK_MEMFUNC(IServerGameClients, ClientCommand, g_gameclients, this, &L4ACPlugin::Hook_ClientCommand, false);
		SH_REMOVE_HOOK_MEMFUNC(IServerGameDLL, GameFrame, g_gamedll, this, &L4ACPlugin::Hook_GameFrame, true);
		g_hooks_added = false;
	}

	L4AC_CONLOG("unloaded after %llu frames / %llu client commands", g_frames, g_commands);
	// Tell a still-attached detector that this producer is gone, so it closes
	// every session instead of treating the last ring contents as live.
	g_shm.Shutdown();
	g_shm.Close();
	return true;
}

void L4ACPlugin::AllPluginsLoaded()
{
	L4AC_CONLOG("AllPluginsLoaded, %llu frames so far", g_frames);
}

// ---------------------------------------------------------------------------
// hook callbacks
// ---------------------------------------------------------------------------

bool L4ACPlugin::Hook_LevelInit(char const *map, char const *ents, char const *old, char const *land, bool load, bool bg)
{
	L4AC_CONLOG("LevelInit map=%s load=%d bg=%d (frames=%llu)", map ? map : "?", (int)load, (int)bg, g_frames);

	if (map)
	{
		_snprintf_s(g_mapname, sizeof(g_mapname), _TRUNCATE, "%s", map);
		g_shm.UpdateServerInfo(g_mapname, 0, 1.0f / 30.0f, 0, 0);
		g_shm.Write(L4AC_EV_LEVEL_INIT, 0, L4acTick(), L4AC_SLOT_SERVER, 0, map, (uint32_t)strlen(map));
		g_shm.Heartbeat();
	}

	RETURN_META_VALUE(MRES_IGNORED, false);
}

void L4ACPlugin::Hook_ServerActivate(edict_t *edicts, int count, int maxclients)
{
	L4AC_CONLOG("ServerActivate edicts=%d maxclients=%d (frames=%llu)", count, maxclients, g_frames);

	ForceHibernateOff();

	g_maxclients = (uint32_t)maxclients;
	g_shm.UpdateServerInfo(g_mapname, 0, 1.0f / 30.0f, g_maxclients, g_player_count);
	{
		char info[64];
		_snprintf_s(info, sizeof(info), _TRUNCATE, "edicts=%d maxclients=%d", count, maxclients);
		g_shm.Write(L4AC_EV_SERVER_ACTIVATE, 0, L4acTick(), L4AC_SLOT_SERVER, 0, info, (uint32_t)strlen(info));
	}
	g_shm.Heartbeat();

	RETURN_META(MRES_IGNORED);
}

void L4ACPlugin::Hook_PreClientUpdate(bool simulating)
{
	static unsigned long long pc = 0;
	if (++pc <= 3 || (pc % 120) == 0)
	{
		L4AC_CONLOG("PreClientUpdate %llu simulating=%d frames=%llu", pc, (int)simulating, g_frames);
	}
	RETURN_META(MRES_IGNORED);
}

void L4ACPlugin::Hook_GameFrame(bool simulating)
{
	double t0 = L4acQpc();
	g_frames++;
	EmitEyeSnapshot();
	double t_eye = L4acQpc();

	// Cheap: one volatile read when the ring is empty. The detector pushes at
	// most a handful of admin commands per round.
	L4acPollCommands(4);
	double t_poll = L4acQpc();

	// 1 Hz heartbeat + server info refresh; the reader uses the heartbeat to
	// tell "server gone" from "server idle".
	if ((g_frames % 30) == 0 && g_shm.IsOpen())
	{
		CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
		g_shm.UpdateServerInfo(g_mapname,
			gv ? (uint32_t)gv->tickcount : (uint32_t)g_frames,
			gv ? gv->interval_per_tick : (1.0f / 30.0f),
			g_maxclients, g_player_count);
		g_shm.Heartbeat();
	}

	if (g_frames <= 3)
	{
		L4AC_CONLOG("first frame %llu simulating=%d", g_frames, (int)simulating);
	}
	else if (g_frames - g_last_log_frame >= 60)
	{
		g_last_log_frame = g_frames;
		L4AC_CONLOG("frames=%llu commands=%llu simulating=%d", g_frames, g_commands, (int)simulating);
	}

	g_prof_eye_ms += (t_eye - t0);
	g_prof_poll_ms += (t_poll - t_eye);
	g_prof_frame_ms += (L4acQpc() - t0);
	g_prof_n++;
	if ((g_frames % 300) == 0)
	{
		L4acProfFlush();
	}

	RETURN_META(MRES_IGNORED);
}

void L4ACPlugin::Hook_ClientCommand(edict_t *pEntity, const CCommand &args)
{
	double t0 = L4acQpc();
	g_commands++;

	const char *cmd = args.ArgC() > 0 ? args.Arg(0) : "";
	int idx = L4acEdictIndex(pEntity);
	L4acEmitPlayerInfo(pEntity);

	if (g_commands <= 200)
	{
		L4AC_CONLOG("ClientCommand[%d] player=%d cmd=\"%s\" argc=%d", (int)g_commands, idx, cmd, args.ArgC());
	}

	if (g_shm.IsOpen())
	{
		char line[256];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "cmd=%s argc=%d", cmd, args.ArgC());
		g_shm.Write(L4AC_EV_CLIENT_COMMAND, 0, L4acTick(), (idx >= 0) ? (uint32_t)idx : L4AC_SLOT_NONE,
			L4acSteamID(pEntity), line, (uint32_t)strlen(line));
	}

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

	if (g_shm.IsOpen())
	{
		char line[256];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "name=%s addr=%s", pszName ? pszName : "?", pszAddress ? pszAddress : "?");
		g_shm.Write(L4AC_EV_PLAYER_CONNECT, 0, L4acTick(), (idx >= 0) ? (uint32_t)idx : L4AC_SLOT_NONE, 0,
			line, (uint32_t)strlen(line));
	}

	RETURN_META_VALUE(MRES_IGNORED, true);
}

void L4ACPlugin::Hook_ClientDisconnect(edict_t *pEntity)
{
	int idx = L4acEdictIndex(pEntity);
	L4AC_CONLOG("ClientDisconnect slot=%d", idx);

	if (idx > 0 && idx < 256 && g_player_slot[idx])
	{
		g_player_slot[idx] = false;
		g_ident_ms[idx] = 0;
		if (g_player_count > 0)
		{
			g_player_count--;
		}
	}

	if (g_shm.IsOpen())
	{
		char line[64];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "slot=%d", idx);
		g_shm.Write(L4AC_EV_PLAYER_DISCONNECT, 0, L4acTick(), (idx >= 0) ? (uint32_t)idx : L4AC_SLOT_NONE, 0,
			line, (uint32_t)strlen(line));
	}

	RETURN_META(MRES_IGNORED);
}

void L4ACPlugin::Hook_ClientPutInServer(edict_t *pEntity, char const *playername)
{
	int idx = L4acEdictIndex(pEntity);
	L4AC_CONLOG("ClientPutInServer slot=%d name=%s", idx, playername ? playername : "?");

	if (idx > 0 && idx < 256 && !g_player_slot[idx])
	{
		g_player_slot[idx] = true;
		g_player_count++;
	}

	// now that the client is fully in the game GetPlayerInfo() has the
	// authoritative name + SteamID64; everything else keys off this record
	char nm[96];
	L4acPlayerName(pEntity, nm, sizeof(nm));
	uint64_t sid = L4acSteamID(pEntity);
	L4AC_CONLOG("ClientPutInServer ident slot=%d name=%s sid=%llu", idx, nm, (unsigned long long)sid);
	g_ident_ms[idx > 0 && idx < 256 ? idx : 0] = 0; // force an immediate PLAYER_INFO emit

	// Second blacklist chance: at ClientConnect the SteamID may not have been
	// available yet, so a banned player can slip in as "unauthenticated".
	if (sid != 0 && g_bans.Contains(sid))
	{
		L4AC_CONLOG("ClientPutInServer REJECTED slot=%d sid=%llu reason=%s", idx,
			(unsigned long long)sid, g_bans.ReasonFor(sid));
		char cmd[256];
		int userid = g_engine->GetPlayerUserId(pEntity);
		_snprintf_s(cmd, sizeof(cmd), _TRUNCATE, "kickid %d %s", userid, g_kick_notice);
		g_engine->ServerCommand(cmd);
		RETURN_META(MRES_IGNORED);
	}

	if (g_shm.IsOpen())
	{
		char line[192];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "name=%s sid=%llu", nm, (unsigned long long)sid);
		g_shm.Write(L4AC_EV_PLAYER_INFO, 0, L4acTick(), (idx >= 0) ? (uint32_t)idx : L4AC_SLOT_NONE,
			sid, line, (uint32_t)strlen(line));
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

	if (g_shm.IsOpen())
	{
		char line[160];
		_snprintf_s(line, sizeof(line), _TRUNCATE, "numcmds=%d total=%d dropped=%d", numcmds, totalcmds, dropped_packets);
		g_shm.Write(L4AC_EV_USERCMD_BATCH, 0, L4acTick(), (idx >= 0) ? (uint32_t)idx : L4AC_SLOT_NONE, 0,
			line, (uint32_t)strlen(line));
	}

	// Decode the delta compressed commands on a private copy of the bit stream
	// (identical to CServerGameClients::ProcessUsercmds, game/server/gameinterface.cpp:2671-2679)
	// and only report the ones the server is about to run, i.e. cmds[0..numcmds-1].
	if (buf && !ignore && totalcmds > 0 && totalcmds < 63)
	{
		int startbit = buf->GetNumBitsRead();

		L4acUserCmd cmds[64];
		L4acUserCmd nullcmd;
		L4acResetUserCmd(&nullcmd);

		const L4acUserCmd *from = &nullcmd;
		for (int i = totalcmds - 1; i >= 0; i--)
		{
			L4acReadUserCmd(buf, &cmds[i], from);
			from = &cmds[i];
		}

		bool ok = !buf->IsOverflowed();
		buf->Seek(startbit);

		if (ok)
		{
			uint64_t sid = L4acSteamID(player);
			int emit = (numcmds > 0) ? numcmds : 0;
			if (emit > totalcmds)
			{
				emit = totalcmds;
			}

			// cmds[] was decoded newest-first (the decoder walks totalcmds-1 -> 0),
			// so the records must be re-ordered ascending before they reach the
			// detector: it derives yaw/cmdnum deltas from the order we publish.
			int order[64];
			for (int i = 0; i < emit; i++)
			{
				order[i] = i;
			}
			for (int a = 1; a < emit; a++)
			{
				int key = order[a];
				int b = a - 1;
				while (b >= 0 && cmds[order[b]].command_number > cmds[key].command_number)
				{
					order[b + 1] = order[b];
					b--;
				}
				order[b + 1] = key;
			}

			for (int k = 0; k < emit; k++)
			{
				int i = order[k];
				L4acUserCmd *c = &cmds[i];
				if (batches <= 20)
				{
					L4AC_CONLOG("  usercmd[%d] n=%d t=%d va=%.2f,%.2f,%.2f mv=%.0f,%.0f,%.0f b=0x%08X i=%d w=%d md=%d,%d",
						i, c->command_number, c->tick_count,
						c->viewangles[0], c->viewangles[1], c->viewangles[2],
						c->forwardmove, c->sidemove, c->upmove,
						c->buttons, (int)c->impulse, c->weaponselect, c->mousedx, c->mousedy);
				}

				if (!g_shm.IsOpen())
				{
					continue;
				}
				char line[192];
				_snprintf_s(line, sizeof(line), _TRUNCATE,
					"n=%d t=%d va=%.2f,%.2f,%.2f mv=%.0f,%.0f,%.0f b=%d i=%d w=%d sub=%d md=%d,%d",
					c->command_number, c->tick_count,
					c->viewangles[0], c->viewangles[1], c->viewangles[2],
					c->forwardmove, c->sidemove, c->upmove,
					c->buttons, (int)c->impulse, c->weaponselect, c->weaponsubtype,
					c->mousedx, c->mousedy);
				g_shm.Write(L4AC_EV_USERCMD, 0, (uint32_t)(c->tick_count > 0 ? c->tick_count : L4acTick()),
					(idx >= 0) ? (uint32_t)idx : L4AC_SLOT_NONE, sid, line, (uint32_t)strlen(line));
			}
		}
	}

	double dt = L4acQpc() - t0;
	g_prof_uc_ms += dt;
	if (dt > g_prof_uc_max_ms)
	{
		g_prof_uc_max_ms = dt;
	}

	RETURN_META_VALUE(MRES_IGNORED, 0.0f);
}

// ---------------------------------------------------------------------------
// hand-written interface export (PLUGIN_EXPOSE workaround)
// ---------------------------------------------------------------------------

extern "C" __declspec(dllexport) void *CreateInterface(const char *name, int *code)
{
	if (name && !strcmp(name, METAMOD_PLAPI_NAME))
	{
		return static_cast<void *>(&s_L4AC);
	}
	if (code)
	{
		*code = 0;
	}
	return nullptr;
}

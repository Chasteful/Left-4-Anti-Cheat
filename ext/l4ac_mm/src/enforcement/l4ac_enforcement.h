// L4AC -- enforcement: kick / permanent SteamID blacklist.
#pragma once

#include <stdint.h>

struct edict_t;

// Kick one connected client slot. `reason` goes to our log, `message`/notice is
// what the client sees ("L4AC" unless kickmsg supplied an explicit text).
bool L4acKickSlot(int slot, const char *reason, const char *source, const char *message = nullptr);

// Kick every connected client that currently resolves to `sid`.
void L4acKickSteamID(uint64_t sid, const char *reason, const char *source);

// Blacklist a SteamID (persisted to bans.txt) and kick it if online.
bool L4acBanSteamID(uint64_t sid, const char *reason, const char *source);

// ClientConnect rejection text for a banned client, or nullptr.
const char *L4acRejectReason(edict_t *pEntity);

// ---- blacklist file (owned by L4acBanList in g_L4AC) ----
void L4acInitBans(const char *path);
bool L4acIsBanned(uint64_t sid);
const char *L4acBanReason(uint64_t sid);
int L4acBanCount();
const char *L4acBanPath();
bool L4acUnbanSteamID(uint64_t sid);
void L4acReloadBans();

// Shown in the server's kick message (and therefore on the client's screen).
// Deliberately generic: the player must not learn which check fired.
void L4acSetKickNotice(const char *text);
const char *L4acKickNotice();

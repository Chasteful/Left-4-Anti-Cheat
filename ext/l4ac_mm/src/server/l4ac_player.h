// L4AC -- client identity, eye origin and slot lookups.
//
// Everything here reads the server interfaces only (IServerGameClients /
// CPlayerState / ICollideable), so it does not depend on the game dll's private
// CBaseEntity layout.
#pragma once

#include <stdint.h>
#include <stddef.h>

struct edict_t;
class Vector;

int L4acEdictIndex(edict_t *pEntity);

// SteamID64 of a client (0 for bots / not yet authenticated).
uint64_t L4acSteamID(edict_t *pEntity);

// Name of a client ("") into buf; returns buf.
const char *L4acPlayerName(edict_t *pEntity, char *buf, size_t buflen);

// Re-emit the identity record, throttled to once per 5 s per slot.
void L4acEmitPlayerInfo(edict_t *pEntity);

// Head position of a non-player entity (a common infected), from its OBB.
bool L4acEntityHead(edict_t *e, Vector *out);

// Eye origin + server-side view angles, sampled at 5 Hz from GameFrame.
void L4acEmitEyeSnapshot();

edict_t *L4acEdictForSlot(int slot);

int L4acSlotForUserID(int userid);

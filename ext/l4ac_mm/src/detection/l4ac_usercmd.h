// L4AC -- usercmd capture (raw events only, no judgement).
#pragma once

#include "usercmd_read.h" // L4acUserCmd

class bf_read;
struct edict_t;

// Decode the delta compressed commands on a private copy of the bit stream
// (identical to CServerGameClients::ProcessUsercmds, game/server/gameinterface.cpp:2671-2679)
// and seek the reader back so the engine parses the packet itself. Returns false
// when the stream overflowed.
bool L4acDecodeUserCmds(bf_read *buf, int totalcmds, L4acUserCmd *cmds);

// cmds[] was decoded newest-first (the decoder walks totalcmds-1 -> 0), so order[]
// re-orders the first `count` of them ascending by command_number: the detector
// derives yaw/cmdnum deltas from the order we publish.
void L4acOrderUserCmds(const L4acUserCmd *cmds, int count, int *order);

// Emit the first `emit` commands (in order[]) as L4AC_EV_USERCMD records.
void L4acEmitUserCmds(edict_t *player, int slot, int emit, const L4acUserCmd *cmds,
	const int *order, unsigned long long batches);

// Minimal copy of the SDK usercmd reader, used to decode the commands the client
// sends inside IServerGameClients::ProcessUsercmds.
//
// Source: C:\Community\sdks\hl2sdk-l4d2\game\shared\usercmd.cpp (ReadUsercmd) and
// game\shared\usercmd.h (CUserCmd). The HL2_DLL-only branch (entitygroundcontact)
// is compiled out for L4D2, exactly like the SDK build.
//
// We read a private copy of the buffer and then seek back, so the engine still
// parses the packet itself.

#pragma once

#include <tier1/bitbuf.h>
#include <const.h>

// defined in game/shared/usercmd.cpp (not exported by any header)
#ifndef WEAPON_SUBTYPE_BITS
#define WEAPON_SUBTYPE_BITS 6
#endif

struct MacUserCmd
{
	int command_number;
	int tick_count;
	float viewangles[3];
	float forwardmove;
	float sidemove;
	float upmove;
	int buttons;
	unsigned char impulse;
	int weaponselect;
	int weaponsubtype;
	short mousedx;
	short mousedy;
};

inline void MacResetUserCmd(MacUserCmd *cmd)
{
	memset(cmd, 0, sizeof(*cmd));
}

// delta-decoded read, mirrors ReadUsercmd() from the SDK
inline void MacReadUserCmd(bf_read *buf, MacUserCmd *move, const MacUserCmd *from)
{
	*move = *from;

	if (buf->ReadOneBit())
	{
		move->command_number = (int)buf->ReadUBitLong(32);
	}
	else
	{
		move->command_number = from->command_number + 1;
	}

	if (buf->ReadOneBit())
	{
		move->tick_count = (int)buf->ReadUBitLong(32);
	}
	else
	{
		move->tick_count = from->tick_count + 1;
	}

	if (buf->ReadOneBit())
	{
		move->viewangles[0] = buf->ReadFloat();
	}
	if (buf->ReadOneBit())
	{
		move->viewangles[1] = buf->ReadFloat();
	}
	if (buf->ReadOneBit())
	{
		move->viewangles[2] = buf->ReadFloat();
	}

	if (buf->ReadOneBit())
	{
		move->forwardmove = buf->ReadFloat();
	}
	if (buf->ReadOneBit())
	{
		move->sidemove = buf->ReadFloat();
	}
	if (buf->ReadOneBit())
	{
		move->upmove = buf->ReadFloat();
	}

	if (buf->ReadOneBit())
	{
		move->buttons = (int)buf->ReadUBitLong(32);
	}

	if (buf->ReadOneBit())
	{
		move->impulse = (unsigned char)buf->ReadUBitLong(8);
	}

	if (buf->ReadOneBit())
	{
		move->weaponselect = (int)buf->ReadUBitLong(MAX_EDICT_BITS);
		if (buf->ReadOneBit())
		{
			move->weaponsubtype = (int)buf->ReadUBitLong(WEAPON_SUBTYPE_BITS);
		}
	}

	if (buf->ReadOneBit())
	{
		move->mousedx = (short)buf->ReadShort();
	}
	if (buf->ReadOneBit())
	{
		move->mousedy = (short)buf->ReadShort();
	}
}

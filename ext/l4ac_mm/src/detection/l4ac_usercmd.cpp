// L4AC -- usercmd capture (raw events only, no judgement).
#include "detection/l4ac_usercmd.h"

#include <tier1/bitbuf.h>

#include "core/l4ac_context.h"
#include "core/l4ac_log.h"
#include "server/l4ac_player.h"

bool L4acDecodeUserCmds(bf_read *buf, int totalcmds, L4acUserCmd *cmds)
{
	int startbit = buf->GetNumBitsRead();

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
	return ok;
}

void L4acOrderUserCmds(const L4acUserCmd *cmds, int count, int *order)
{
	for (int i = 0; i < count; i++)
	{
		order[i] = i;
	}
	for (int a = 1; a < count; a++)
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
}

void L4acEmitUserCmds(edict_t *player, int slot, int emit, const L4acUserCmd *cmds,
	const int *order, unsigned long long batches)
{
	uint64_t sid = L4acSteamID(player);
	for (int k = 0; k < emit; k++)
	{
		int i = order[k];
		const L4acUserCmd *c = &cmds[i];
		if (batches <= 20)
		{
			L4AC_CONLOG("  usercmd[%d] n=%d t=%d va=%.9g,%.9g,%.9g mv=%.0f,%.0f,%.0f b=0x%08X i=%d w=%d md=%d,%d",
				i, c->command_number, c->tick_count,
				c->viewangles[0], c->viewangles[1], c->viewangles[2],
				c->forwardmove, c->sidemove, c->upmove,
				c->buttons, (int)c->impulse, c->weaponselect, c->mousedx, c->mousedy);
		}

		if (!g_L4AC.shm.IsOpen())
		{
			continue;
		}
		char line[192];
		// %.9g round-trips a float exactly (FLT_DECIMAL_DIG). Never lower this:
		// the detector's MX aim heuristics test exact angle properties (AIM_BASIC
		// flags a pitch that is a multiple of 0.01), and a rounded payload like
		// %.2f puts every angle on that grid, so the heuristic ends up flagging
		// the formatter.
		_snprintf_s(line, sizeof(line), _TRUNCATE,
			"n=%d t=%d va=%.9g,%.9g,%.9g mv=%.0f,%.0f,%.0f b=%d i=%d w=%d sub=%d md=%d,%d",
			c->command_number, c->tick_count,
			c->viewangles[0], c->viewangles[1], c->viewangles[2],
			c->forwardmove, c->sidemove, c->upmove,
			c->buttons, (int)c->impulse, c->weaponselect, c->weaponsubtype,
			c->mousedx, c->mousedy);
		g_L4AC.shm.Write(L4AC_EV_USERCMD, 0, (uint32_t)(c->tick_count > 0 ? c->tick_count : L4acTick()),
			(slot >= 0) ? (uint32_t)slot : L4AC_SLOT_NONE, sid, line, (uint32_t)strlen(line));
	}
}

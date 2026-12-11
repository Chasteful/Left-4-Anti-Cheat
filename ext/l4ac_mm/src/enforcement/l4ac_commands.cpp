// L4AC -- reverse command channel (written by the Rust detection process).
#include "enforcement/l4ac_commands.h"

#include <stdlib.h> // atoi
#include <string.h> // strchr / strlen

#include "core/l4ac_context.h"
#include "core/l4ac_log.h"
#include "enforcement/l4ac_enforcement.h"

void L4acHandleCommand(char *line)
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
		L4acSetKickNotice(rest);
		L4AC_Log("command: notice set to \"%s\"", L4acKickNotice());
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
			bool ok = L4acUnbanSteamID(sid);
			L4AC_Log("command: unban %llu -> %s (blacklist now %d)", sid, ok ? "removed" : "not present",
				L4acBanCount());
		}
	}
	else if (_stricmp(verb, "reload") == 0)
	{
		L4acReloadBans();
		L4AC_Log("command: reloaded %s (%d entries)", L4acBanPath(), L4acBanCount());
	}
	else if (_stricmp(verb, "ping") == 0)
	{
		L4AC_Log("command: ping");
	}
	else if (_stricmp(verb, "raw") == 0)
	{
		// escape hatch for debugging: run an arbitrary server command
		L4AC_Log("command: raw \"%s\"", rest);
		if (g_L4AC.engine && rest[0])
		{
			g_L4AC.engine->ServerCommand(rest);
		}
	}
	else
	{
		L4AC_Log("command: unknown verb \"%s\"", verb);
	}
}

void L4acPollCommands(int budget)
{
	if (!g_L4AC.cmd.IsOpen())
	{
		// the detector usually starts after the server: retry at ~1 Hz so the
		// channel comes alive without a server restart
		if ((g_L4AC.frames % 30) == 0)
		{
			g_L4AC.cmd.Open();
			L4AC_Log("command ring: open=%d", g_L4AC.cmd.IsOpen() ? 1 : 0);
		}
		if (!g_L4AC.cmd.IsOpen())
		{
			return;
		}
	}
	char line[1088];
	for (int i = 0; i < budget; i++)
	{
		if (!g_L4AC.cmd.Poll(line, sizeof(line)))
		{
			break;
		}
		L4acHandleCommand(line);
	}
}

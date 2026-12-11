// L4AC -- server cvars.
//
// L4D2 boots an empty server straight into hibernation ("Server is hibernating"),
// which stops the GameFrame loop entirely. These are hidden cvars: they are not
// registered as normal commands but ICvar::FindVar can still reach them.
#include "server/l4ac_server.h"

#include "core/l4ac_context.h"
#include "core/l4ac_log.h"

void L4acForceHibernateOff(void)
{
	const char *names[] = { "sv_hibernate_when_empty", "sv_hibernate_ms" };
	for (int i = 0; i < 2; i++)
	{
		ConVar *cv = g_L4AC.cvar->FindVar(names[i]);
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

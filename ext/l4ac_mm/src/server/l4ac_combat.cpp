// L4AC -- combat gate: server-confirmed hits (player_hurt / infected_hurt).
//
// MX's RNN model only starts collecting rotations after the server confirmed an
// attack on an entity. L4D2 has no attack packet: `IN_ATTACK` is a held button,
// so gating on it let a player who fires into empty air feed the model for as
// long as the trigger stays down (the 27 s clip false-positive). The engine's
// damage events are the server-side equivalent of "the attack landed", so the
// collector relays one PLAYER_HIT record per damaging hit and the aim rules use
// that as their combat gate.
#include "server/l4ac_combat.h"

#include <cdll_int.h>    // player_info_t
#include <PlayerState.h> // CPlayerState::v_angle
#include <tier1/strtools.h> // Q_stricmp

#include "core/l4ac_context.h"
#include "core/l4ac_log.h"
#include "server/l4ac_player.h"

class L4acHitListener : public IGameEventListener2
{
public:
	void FireGameEvent(IGameEvent *event) override
	{
		if (!event || !g_L4AC.shm.IsOpen() || !g_L4AC.engine)
		{
			return;
		}
		const char *kind = event->GetName();
		// "player_hurt": victim is a survivor (a survivor shot the survivor, or a
		// special infected hit one). "infected_hurt": a survivor damaged a
		// special/common infected. Both mean a shot that the server accepted.
		const bool survivorHurt = kind && Q_stricmp(kind, "player_hurt") == 0;
		if (!survivorHurt && !(kind && Q_stricmp(kind, "infected_hurt") == 0))
		{
			return;
		}

		int attacker_userid = event->GetInt("attacker", 0);
		if (attacker_userid == 0)
		{
			return; // world damage (fall, fire, explosion) is not a player shot
		}
		CGlobalVars *gv = g_SMAPI ? g_SMAPI->GetCGlobals() : nullptr;
		if (!gv || !gv->pEdicts)
		{
			return;
		}
		int idx = L4acSlotForUserID(attacker_userid);
		if (idx <= 0 && !survivorHurt && attacker_userid > 0 && attacker_userid < 256)
		{
			// `infected_hurt` fills `attacker` with the shooter's *entity index*,
			// while `player_hurt` uses a userid. Accept the entity-index reading
			// only for infected_hurt: otherwise a stale userid that happens to
			// match a live edict index could attribute the hit to the wrong
			// player. Without this branch every common-infected hit is dropped.
			edict_t *maybe = &gv->pEdicts[attacker_userid];
			if (maybe && !maybe->IsFree() && g_L4AC.engine->GetPlayerUserId(maybe) > 0)
			{
				idx = attacker_userid;
			}
		}
		if (idx <= 0 || idx >= 256)
		{
			return;
		}
		player_info_t pi;
		ZeroMemory(&pi, sizeof(pi));
		if (!g_L4AC.engine->GetPlayerInfo(idx, &pi))
		{
			return;
		}
		if (pi.fakeplayer)
		{
			return; // engine AI has no client behind it and no usercmds
		}
		int dmg = event->GetInt("dmg_health", 0);
		if (dmg <= 0)
		{
			// L4D2 spells the shot damage differently per event: the
			// survivor-facing `player_hurt` carries `dmg_health`, while the
			// common-infected `infected_hurt` carries `amount`. Reading only
			// `dmg_health`/`damage` silently dropped every common-infected hit.
			dmg = event->GetInt("amount", 0);
		}
		if (dmg <= 0)
		{
			dmg = event->GetInt("damage", 0);
		}
		if (dmg <= 0)
		{
			return; // 0-damage events (e.g. blocked) do not prove a shot landed
		}
		// One diagnostic line per run: which damage key and which `attacker`
		// reading the engine actually used for common-infected damage. Keeps the
		// hot path clean while making a future silent regression visible in the
		// server log.
		static bool probe_logged = false;
		if (!survivorHurt && !probe_logged)
		{
			probe_logged = true;
			L4AC_Log("infected_hurt probe: attacker_raw=%d slot=%d dmg_health=%d amount=%d damage=%d hitgroup=%d entityid=%d",
				attacker_userid, idx, event->GetInt("dmg_health", 0), event->GetInt("amount", 0),
				event->GetInt("damage", 0), event->GetInt("hitgroup", 0), event->GetInt("entityid", 0));
		}
		const char *weapon = event->GetString("weapon", "?");
		if (!weapon || weapon[0] == '\0')
		{
			weapon = "?";
		}
		int hitgroup = event->GetInt("hitgroup", 0);
		edict_t *e = &gv->pEdicts[idx];
		// Shot geometry. The angle rules can only tell "the view moved" from the
		// usercmd stream; they cannot tell what the view was aimed at. The server
		// knows both ends of the shot, so relay them: the shooter's eye, the
		// angles the server held at that instant, and the victim's head.
		Vector aeye(0.0f, 0.0f, 0.0f);
		g_L4AC.gameclients->ClientEarPosition(e, &aeye);
		QAngle ava(0.0f, 0.0f, 0.0f);
		if (CPlayerState *aps = g_L4AC.gameclients->GetPlayerState(e))
		{
			ava = aps->v_angle;
		}
		int tgt = -1;
		Vector veye(0.0f, 0.0f, 0.0f);
		if (survivorHurt)
		{
			tgt = L4acSlotForUserID(event->GetInt("userid", 0));
			if (tgt > 0 && tgt < 256)
			{
				edict_t *ve = &gv->pEdicts[tgt];
				if (ve && !ve->IsFree())
				{
					g_L4AC.gameclients->ClientEarPosition(ve, &veye);
				}
			}
		}
		else
		{
			int eid = event->GetInt("entityid", 0);
			if (eid > 0 && eid < gv->maxEntities)
			{
				edict_t *ve = &gv->pEdicts[eid];
				if (ve && !ve->IsFree())
				{
					L4acEntityHead(ve, &veye);
				}
			}
		}
		// tgt is -1 when the victim could not be resolved; aeye/veye stay zero
		// and the aim rules fall back to the angle-only path for that record.
		char line[256];
		_snprintf_s(line, sizeof(line), _TRUNCATE,
			"dmg=%d weapon=%s hitgroup=%d tgt=%d vk=%s aeye=%.1f,%.1f,%.1f ava=%.2f,%.2f,%.2f veye=%.1f,%.1f,%.1f",
			dmg, weapon, hitgroup, tgt, survivorHurt ? "player" : "common",
			aeye.x, aeye.y, aeye.z, ava.x, ava.y, ava.z, veye.x, veye.y, veye.z);
		g_L4AC.shm.Write(L4AC_EV_PLAYER_HIT, 0, L4acTick(), (uint32_t)idx, L4acSteamID(e),
			line, (uint32_t)strlen(line));
	}

	int GetEventDebugID(void) override
	{
		return EVENT_DEBUG_ID_INIT;
	}
};

static L4acHitListener g_hit_listener;
static bool g_hit_listeners_added = false;

void L4acEnsureGameEventHooks(void)
{
	if (g_hit_listeners_added || !g_L4AC.gameevents)
	{
		return;
	}
	bool player = g_L4AC.gameevents->AddListener(&g_hit_listener, "player_hurt", true);
	bool infected = g_L4AC.gameevents->AddListener(&g_hit_listener, "infected_hurt", true);
	if (player || infected)
	{
		g_hit_listeners_added = true;
		L4AC_Log("game event listener: player_hurt=%d infected_hurt=%d", (int)player, (int)infected);
	}
}

void L4acRemoveGameEventHooks(void)
{
	if (g_hit_listeners_added && g_L4AC.gameevents)
	{
		g_L4AC.gameevents->RemoveListener(&g_hit_listener);
		g_hit_listeners_added = false;
	}
}

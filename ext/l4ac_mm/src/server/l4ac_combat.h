// L4AC -- combat gate: server-confirmed hits (player_hurt / infected_hurt).
#pragma once

// Register the game event listeners. Needs the game event manager, which only
// exists once the engine is up; idempotent, so Load() and ServerActivate() can
// both call it.
void L4acEnsureGameEventHooks();

// Remove the listeners (Unload): safe to call when they were never added.
void L4acRemoveGameEventHooks();

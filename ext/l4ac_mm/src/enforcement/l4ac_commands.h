// L4AC -- reverse command channel (written by the Rust detection process).
#pragma once

//   notice <text>              -- set the generic kick message
//   kick <slot> <reason...>    -- kick one player
//   kickmsg <slot> <text...>   -- kick with a client-visible message
//   ban <steamid> <reason...>  -- blacklist (and kick if online)
//   unban <steamid>            -- remove from the blacklist
//   reload                     -- re-read bans.txt from disk
//   ping                       -- liveness probe, logged only
//   raw <command...>           -- escape hatch: run an arbitrary server command

// Execute one command line in place (the buffer may be rewritten).
void L4acHandleCommand(char *line);

// Drain up to `budget` records from the ring; reopens the mapping at ~1 Hz when
// the detector has not created it yet.
void L4acPollCommands(int budget);

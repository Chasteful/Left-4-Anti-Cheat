// L4AC -- in-server console commands (admin use; the detection process uses
// the ring instead).
#pragma once

// Register mac_kickid / l4ac_banid / mac_unban / l4ac_bans with ICvar.
void L4acRegisterAdminCommands();

void L4acUnregisterAdminCommands();

// L4AC -- server cvars.
#pragma once

// Force the hibernation cvars off: L4D2 boots an empty server straight into
// hibernation, which stops the GameFrame loop entirely and would make every
// per-frame rule dead.
void L4acForceHibernateOff();

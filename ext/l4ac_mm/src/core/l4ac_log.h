// L4AC -- file logger.
#pragma once

// Point the logger at <basedir>\addons\l4ac\logs\l4ac_mm.log and create the
// directory. Until this runs L4AC_Log() is a no-op, so nothing writes before
// Load() has a gamedir.
void L4acLogInit(const char *basedir);

// Append one timestamped line to the file log.
void L4AC_Log(const char *fmt, ...);

// Append to the file log as well. NOTE: despite the name this has always been
// file-only (it forwards to L4AC_Log); kept for the historical call sites and
// for a future real console sink.
void L4AC_CONLOG(const char *fmt, ...);

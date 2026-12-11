// L4AC -- file logger.
//
// Log lives in <gamedir>\addons\l4ac\logs so an install is self-contained.
#include "core/l4ac_log.h"

#include <stdio.h>
#include <stdarg.h>
#include <windows.h>

static char g_logpath[MAX_PATH] = { 0 };

void L4acLogInit(const char *basedir)
{
	char logdir[MAX_PATH];
	_snprintf_s(logdir, sizeof(logdir), _TRUNCATE, "%s\\addons\\l4ac\\logs", basedir);
	CreateDirectoryA(logdir, nullptr);
	_snprintf_s(g_logpath, sizeof(g_logpath), _TRUNCATE, "%s\\l4ac_mm.log", logdir);
}

void L4AC_Log(const char *fmt, ...)
{
	char buf[2048];
	va_list ap;
	va_start(ap, fmt);
	_vsnprintf_s(buf, sizeof(buf), _TRUNCATE, fmt, ap);
	va_end(ap);

	if (!g_logpath[0])
	{
		return;
	}

	FILE *fp = nullptr;
	if (fopen_s(&fp, g_logpath, "a") == 0 && fp)
	{
		SYSTEMTIME st;
		GetLocalTime(&st);
		fprintf(fp, "[%02d:%02d:%02d.%03d] %s\n", st.wHour, st.wMinute, st.wSecond, st.wMilliseconds, buf);
		fclose(fp);
	}
}

void L4AC_CONLOG(const char *fmt, ...)
{
	char buf[2048];
	va_list ap;
	va_start(ap, fmt);
	_vsnprintf_s(buf, sizeof(buf), _TRUNCATE, fmt, ap);
	va_end(ap);

	L4AC_Log("%s", buf);
}

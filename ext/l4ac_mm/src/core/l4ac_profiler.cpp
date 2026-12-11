// L4AC -- frame profiler.
//
// Added 2026-11-28 after a user reported 1-3 fps with the plugin installed. Every
// hook body is timed with QPC and averaged over 300 frames; the numbers go to the
// log (and are cheap: one timestamp per section, no allocation).
#include "core/l4ac_profiler.h"

#include <windows.h>

#include "core/l4ac_log.h"

static LARGE_INTEGER g_prof_freq = { 0 };
static double g_prof_frame_ms = 0.0;
static double g_prof_eye_ms = 0.0;
static double g_prof_poll_ms = 0.0;
static double g_prof_cmd_ms = 0.0;
static double g_prof_uc_ms = 0.0;
static double g_prof_uc_max_ms = 0.0;
static unsigned long long g_prof_n = 0;

double L4acQpc(void)
{
	if (g_prof_freq.QuadPart == 0)
	{
		QueryPerformanceFrequency(&g_prof_freq);
		if (g_prof_freq.QuadPart == 0)
		{
			g_prof_freq.QuadPart = 1;
		}
	}
	LARGE_INTEGER c;
	QueryPerformanceCounter(&c);
	return (double)c.QuadPart * 1000.0 / (double)g_prof_freq.QuadPart;
}

void L4acProfFrame(double eye_ms, double poll_ms, double frame_ms)
{
	g_prof_eye_ms += eye_ms;
	g_prof_poll_ms += poll_ms;
	g_prof_frame_ms += frame_ms;
	g_prof_n++;
}

void L4acProfUserCmd(double ms)
{
	g_prof_uc_ms += ms;
	if (ms > g_prof_uc_max_ms)
	{
		g_prof_uc_max_ms = ms;
	}
}

void L4acProfFlush(void)
{
	if (g_prof_n == 0)
	{
		return;
	}
	double n = (double)g_prof_n;
	L4AC_Log("prof n=%llu frame=%.3fms eye=%.3fms poll=%.3fms clientcmd=%.3fms usercmds=%.3fms (max %.3f)",
		g_prof_n, g_prof_frame_ms / n, g_prof_eye_ms / n, g_prof_poll_ms / n,
		g_prof_cmd_ms / n, g_prof_uc_ms / n, g_prof_uc_max_ms);
	g_prof_frame_ms = g_prof_eye_ms = g_prof_poll_ms = g_prof_cmd_ms = g_prof_uc_ms = 0.0;
	g_prof_uc_max_ms = 0.0;
	g_prof_n = 0;
}

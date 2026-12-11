// L4AC -- frame profiler (QPC timings averaged over 300 frames).
#pragma once

// Milliseconds from QueryPerformanceCounter (frequency cached, 0 allowed).
double L4acQpc();

// One GameFrame sample: eye snapshot / command poll / whole frame sections.
void L4acProfFrame(double eye_ms, double poll_ms, double frame_ms);

// One ProcessUsercmds sample (sum + max).
void L4acProfUserCmd(double ms);

// Write the averaged line to the log and reset the accumulators.
void L4acProfFlush();

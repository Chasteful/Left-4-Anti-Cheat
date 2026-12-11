@echo off
rem =====================================================================
rem  Deprecated. Kept only as a hint: the real build lives in `xtask`.
rem
rem    cargo run -p xtask -- build --cpp-only
rem    cargo run -p xtask -- build              (web + rust + cpp + dist)
rem
rem  The old script hard-coded SDK paths and produced artefacts outside the
rem  release tree, which is exactly what the build tool replaces.
rem =====================================================================
echo This script is deprecated. Use:
echo.
echo     cargo run -p xtask -- build
echo.
echo (from the repository root; `cargo run -p xtask -- doctor` checks toolchains)
exit /b 1

@echo off
rem =====================================================================
rem  L4AC -- start the detection process.
rem
rem  Double-click this file after the game server is running, then open
rem  http://127.0.0.1:8090/ in a browser to watch the live feed.
rem
rem  The detector finds the game server on its own through the shared
rem  memory ring; it does not need the server's IP, port or RCON password.
rem =====================================================================
setlocal
cd /d "%~dp0"

if not exist l4ac.exe (
  echo [L4AC] l4ac.exe is not next to this script.
  echo [L4AC] Unzip the whole release folder, do not copy files one by one.
  pause
  exit /b 1
)

echo [L4AC] starting detector on http://127.0.0.1:8090/
echo [L4AC] leave this window open; close it or press Ctrl+C to stop.
echo.
l4ac.exe --port 8090 %*
set rc=%ERRORLEVEL%
echo.
echo [L4AC] detector exited with code %rc%
pause
exit /b %rc%

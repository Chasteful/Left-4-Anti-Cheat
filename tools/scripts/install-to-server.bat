@echo off
rem =====================================================================
rem  L4AC -- install the release into a Left 4 Dead 2 server.
rem
rem  Usage:
rem    install-to-server.bat "D:\Left 4 Dead 2"
rem    install-to-server.bat "D:\Left 4 Dead 2" --kill   (stop srcds first)
rem
rem  What it copies (relative to <game>\left4dead2\):
rem    addons\l4ac\bin\l4ac_mm.dll      the extension
rem    addons\metamod\l4ac.vdf          tells MetaMod to load it
rem    addons\l4ac\detector\*.exe       the detection process
rem    addons\l4ac\detector\configs.toml   its config, with bans path filled in
rem
rem  It never overwrites an existing bans.txt.
rem
rem  Works from the release root and from detector\ (it looks one level up).
rem =====================================================================
setlocal
if "%~1"=="" (
  echo Usage: install-to-server.bat "D:\Left 4 Dead 2" [--kill]
  exit /b 1
)
if "%~x1"==".bat" (
  echo Usage: install-to-server.bat "D:\Left 4 Dead 2" ^(drag the GAME folder, not this script^)
  exit /b 1
)
set "SERVER=%~1"
set "KILL=%~2"
set "SRC=%~dp0"
if not exist "%SRC%addons\l4ac\bin\l4ac_mm.dll" set "SRC=%~dp0..\"

if not exist "%SERVER%\left4dead2\addons" (
  echo [L4AC] "%SERVER%" does not look like a L4D2 server ^(no left4dead2\addons^).
  exit /b 1
)

if /i "%KILL%"=="--kill" (
  echo [L4AC] stopping server and detector...
  taskkill /im srcds.exe /f >nul 2>&1
  taskkill /im l4ac.exe /f >nul 2>&1
  ping -n 3 127.0.0.1 >nul
)

set "DST=%SERVER%\left4dead2\addons"
echo [L4AC] installing into %DST%

if not exist "%DST%\l4ac\bin"   mkdir "%DST%\l4ac\bin"
if not exist "%DST%\l4ac\detector" mkdir "%DST%\l4ac\detector"
if not exist "%DST%\metamod"    mkdir "%DST%\metamod"

copy /y "%SRC%addons\l4ac\bin\l4ac_mm.dll" "%DST%\l4ac\bin\l4ac_mm.dll" >nul || goto :fail
copy /y "%SRC%addons\metamod\l4ac.vdf"     "%DST%\metamod\l4ac.vdf" >nul      || goto :fail
copy /y "%SRC%detector\l4ac.exe"    "%DST%\l4ac\detector\l4ac.exe" >nul || goto :fail

if not exist "%DST%\l4ac\bans.txt" (
  echo # L4AC server blacklist -- one SteamID per line: id^|reason>"%DST%\l4ac\bans.txt"
)

rem Write the detector config so it edits the blacklist the extension reads.
> "%DST%\l4ac\detector\configs.toml" echo [punish]
>>"%DST%\l4ac\detector\configs.toml" echo kick_vl = 60
>>"%DST%\l4ac\detector\configs.toml" echo notice = "L4AC"
>>"%DST%\l4ac\detector\configs.toml" echo ban_on_kick = false
>>"%DST%\l4ac\detector\configs.toml" echo.
>>"%DST%\l4ac\detector\configs.toml" echo [paths]
>>"%DST%\l4ac\detector\configs.toml" echo bans_file = "%DST%\l4ac\bans.txt"
>>"%DST%\l4ac\detector\configs.toml" echo suspects_file = "suspects.jsonl"
>>"%DST%\l4ac\detector\configs.toml" echo.
>>"%DST%\l4ac\detector\configs.toml" echo [reasons]
>>"%DST%\l4ac\detector\configs.toml" echo AIM_SNAP = "aim snap without mouse input"
>>"%DST%\l4ac\detector\configs.toml" echo AIMLOCK = "aim lock onto an unseen player"
>>"%DST%\l4ac\detector\configs.toml" echo CMD_SEQ = "usercmd sequence regression"
>>"%DST%\l4ac\detector\configs.toml" echo MOVE_SPOOF = "movement beyond the engine clamp"
>>"%DST%\l4ac\detector\configs.toml" echo CMD_RATE = "usercmd rate above tick rate"
>>"%DST%\l4ac\detector\configs.toml" echo CMD_BURST = "oversized usercmd packets"
>>"%DST%\l4ac\detector\configs.toml" echo CMD_FLOOD = "client command flood"
>>"%DST%\l4ac\detector\configs.toml" echo CONN_FLOOD = "connection flood from one address"
>>"%DST%\l4ac\detector\configs.toml" echo DUCK_DELAY = "duck delay bypass bit"
>>"%DST%\l4ac\detector\configs.toml" echo FIRE_RATE = "fire rate above weapon limit"
>>"%DST%\l4ac\detector\configs.toml" echo TELEPORT = "position jump between samples"

echo.
echo [L4AC] done.
echo   1. start the game server as usual
echo   2. run: %DST%\l4ac\detector\l4ac.exe
echo   3. open http://127.0.0.1:8090/
exit /b 0

:fail
echo [L4AC] copy failed -- was the server running? try again with --kill
exit /b 1


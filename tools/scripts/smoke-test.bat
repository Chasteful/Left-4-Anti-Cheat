@echo off
rem =====================================================================
rem  L4AC -- smoke test, not a gameplay test.
rem
rem    smoke-test.bat                    self check: exe starts, UI answers
rem    smoke-test.bat path\to\session.jsonl   replay a recording instead
rem
rem  Exit code 0 = the detector is healthy. Anything else = read the text
rem  it printed; the usual causes are listed at the bottom.
rem =====================================================================
setlocal enabledelayedexpansion
cd /d "%~dp0"
set "EXE=l4ac.exe"
set "PORT=18090"
if not exist "%EXE%" (
  echo [FAIL] %EXE% is missing.
  exit /b 1
)

if not "%~1"=="" goto :replay

echo.
echo === 1/3 start the detector on port %PORT% ===
start "" /b "%EXE%" --port %PORT% --no-record
ping -n 4 127.0.0.1 >nul

echo.
echo === 2/3 ask the WebUI for its state ===
set "OK=0"
for /l %%i in (1,1,20) do (
  if "!OK!"=="0" (
    curl -s -m 2 -o "%TEMP%\l4ac-health.txt" "http://127.0.0.1:%PORT%/api/health" >nul 2>&1
    if not errorlevel 1 (
      set "OK=1"
    ) else (
      ping -n 2 127.0.0.1 >nul
    )
  )
)
if "!OK!"=="0" (
  echo [FAIL] no answer on http://127.0.0.1:%PORT%/api/health
  taskkill /im "%EXE%" /f >nul 2>&1
  goto :fail
)
type "%TEMP%\l4ac-health.txt"
echo.

echo.
echo === 3/3 stop it ===
taskkill /im "%EXE%" /f >nul 2>&1
ping -n 2 127.0.0.1 >nul
echo.
echo [PASS] detector started and answered on http://127.0.0.1:%PORT%/
echo        (it saw no game server, that is expected outside a running server)
exit /b 0

:replay
echo.
echo === replay %~1 ===
"%EXE%" --replay "%~1" --no-record
if errorlevel 1 goto :fail
echo.
echo [PASS] replay finished. Any [ALERT] lines above list what the rules would
echo        have punished -- on a clean recording that means false positives
echo        and the thresholds in src/checks should be looked at.
exit /b 0

:fail
echo.
echo Common causes:
echo   - Microsoft Visual C++ runtime missing  -^> install the VC++ 2015-2022 redistributable
echo   - port already bound                    -^> netstat -ano ^| findstr %PORT%
echo   - antivirus flagged the exe            -^> whitelist this folder
echo   - 32-bit/64-bit mix-up                 -^> use the exe from the release zip, unchanged
exit /b %ERRORLEVEL%


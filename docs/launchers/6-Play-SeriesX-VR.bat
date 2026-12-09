@echo off
setlocal
title GTA VI - Larp Series X (VR, Xbox Gamepad)
set "LARP_ROOT=%~dp0"
if "%LARP_ROOT:~-1%"=="\" set "LARP_ROOT=%LARP_ROOT:~0,-1%"

if not exist "%LARP_ROOT%\game-dir.txt" (
    echo ERROR: game-dir.txt not found!
    echo Please run 1-Select-Game-Folder.bat first to choose your GTA VI folder.
    pause
    exit /b 1
)

rem Read through PowerShell: configure.ps1 writes game-dir.txt with a UTF-8 BOM, which "set /p" keeps.
set "LARP_GAME_DIR="
for /f "usebackq delims=" %%i in (`powershell.exe -NoProfile -Command "(Get-Content -LiteralPath $env:LARP_ROOT\game-dir.txt -TotalCount 1).Trim()"`) do set "LARP_GAME_DIR=%%i"
set "LARP_GAME_DIR=%LARP_GAME_DIR:"=%"
if "%LARP_GAME_DIR:~-1%"=="\" set "LARP_GAME_DIR=%LARP_GAME_DIR:~0,-1%"
set "LARP_GAME_EXE=%LARP_GAME_DIR%\game_scarlett_master.exe"

if not exist "%LARP_GAME_EXE%" (
    echo ERROR: game_scarlett_master.exe not found at:
    echo   %LARP_GAME_EXE%
    echo Please re-run 1-Select-Game-Folder.bat and pick the correct folder.
    pause
    exit /b 1
)

if not exist "%LARP_ROOT%\cache" mkdir "%LARP_ROOT%\cache"
if not exist "%LARP_ROOT%\data" mkdir "%LARP_ROOT%\data"
if not exist "%LARP_ROOT%\logs" mkdir "%LARP_ROOT%\logs"
if not exist "%LARP_ROOT%\mods" mkdir "%LARP_ROOT%\mods"

set "LARP_CACHE_DIR=%LARP_ROOT%\cache"
set "LARP_DATA_DIR=%LARP_ROOT%\data"
set "LARP_DLSS_PATH=%LARP_ROOT%\bin\dlss"
set "LARP_FSR_PATH=%LARP_ROOT%\bin\fsr"
set "LARP_SHADER_REPLACE=%LARP_ROOT%\bin\shader-replace"
set "LARP_CONTROLS=pad"
set "LARP_PROMPTS=xbox"
set "LARP_KEYBOARD_DRIVING=0"
set "LARP_VR=1"
set "LARP_VR_DISTANCE=3.0"
set "LARP_VR_SCREEN_WIDTH=4.0"
set "LARP_VR_CURVED=1"
rem The virtual screen instead of immersive (Ctrl+F11 switches).
rem set "LARP_VR_MODE=screen"
rem Immersive: an ultrawide output makes the game draw a wider field of view (about 118 degrees across at 5120x1440, 96 at 3440x1440).
rem set "LARP_RESOLUTION=5120x1440"
set "LARP_DISPLAY_MODE=windowed"
set "LARP_PRELOAD_THREADS=high"

echo Starting GTA VI - Larp (Series X, VR virtual screen, Xbox Gamepad)...
if not exist "%LARP_ROOT%\bin\openxr_loader.dll" echo WARNING: bin\openxr_loader.dll not found - VR stays off. See docs\vr.md.
echo Game:     %LARP_GAME_DIR%
echo Mode:     VR virtual screen + Xbox Gamepad (start your headset runtime first)
echo Data:     %LARP_DATA_DIR%
echo Cache:    %LARP_CACHE_DIR%
echo In-game:  F10 = Settings, F9 = Overlay, F7 = 1st-Person, F11 = Recenter VR screen
echo.

pushd "%LARP_ROOT%"
powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$log = Join-Path (Join-Path $env:LARP_ROOT 'logs') ('larp-seriesx-vr-{0:yyyyMMdd-HHmmss}.log' -f (Get-Date)); Write-Host ('Log: ' + $log); & (Join-Path $env:LARP_ROOT 'bin\larp.exe') run $env:LARP_GAME_EXE --console series-x --execute 2>&1 | Tee-Object -FilePath $log; exit $LASTEXITCODE"
set "RC=%ERRORLEVEL%"
popd
if not "%RC%"=="0" pause
exit /b %RC%
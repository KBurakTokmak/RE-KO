@echo off
pushd "%~dp0.."
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Start-AdminTool.ps1" %*
set EXITCODE=%ERRORLEVEL%
popd
if not "%EXITCODE%"=="0" pause
exit /b %EXITCODE%

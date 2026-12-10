@echo off
setlocal DisableDelayedExpansion
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Install-Chrome-Volume.ps1"
if errorlevel 1 pause

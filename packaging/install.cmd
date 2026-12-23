@echo off
rem Installs Firefly from this folder. Double-click it, or run it in a terminal.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1"
if "%FIREFLY_NO_PAUSE%"=="" pause

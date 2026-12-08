@echo off
rem 静默启动被控端：不留控制台窗口，结果写入 DeployLog.txt
chcp 65001 >nul
cd /d "%~dp0"
start "" powershell -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "%~dp0deploy_controlled.ps1"
exit /b

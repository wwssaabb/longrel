@echo off
rem 控制端需要输入对端 IP，跑完自动关闭窗口（不再停住等按键）
chcp 65001 >nul
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0deploy_controller.ps1"
exit /b

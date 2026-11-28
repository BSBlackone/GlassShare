@echo off
chcp 65001 >nul
cd /d "%~dp0app"
if not exist node_modules call npm install
call npm run dist
echo.
echo Kesz! A telepito es a hordozhato .exe itt van: %~dp0app\dist
pause

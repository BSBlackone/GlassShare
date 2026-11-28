@echo off
chcp 65001 >nul
title GlassShare jelzoszerver
cd /d "%~dp0server"
where node >nul 2>nul || (echo Node.js nincs telepitve. Toltsd le: https://nodejs.org ^(LTS^) & pause & exit /b)
if not exist node_modules call npm install
node server.js
pause

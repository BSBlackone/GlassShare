@echo off
chcp 65001 >nul
title GlassShare
cd /d "%~dp0app"
where node >nul 2>nul || (echo Node.js nincs telepitve. Toltsd le: https://nodejs.org ^(LTS^) & pause & exit /b)
if not exist node_modules (
  echo Elso inditas: csomagok telepitese, ez par percig tarthat...
  call npm install || (pause & exit /b)
)
call npm start

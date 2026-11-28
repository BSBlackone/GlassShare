@echo off
rem Sajat forditas (opcionalis). Kell hozza: Rust (https://rustup.rs) es a Visual Studio Build Tools "C++" csomagja.
cd /d "%~dp0src-tauri"
cargo install tauri-cli --version "^2" --locked
cargo tauri build
echo.
echo Kesz! A telepito itt van: %~dp0src-tauri\target\release\bundle\nsis
pause

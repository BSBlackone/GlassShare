// GlassShare – Tauri (Rust) háttér
// A kép/hang rögzítése és kódolása a WebView2 beépített, hardveresen gyorsított WebRTC-jével történik,
// a Rust oldal pedig a natív részeket végzi: monitorok, ablakok, távvezérlés (egér + billentyűzet).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod input;
#[cfg(all(windows, target_env = "gnu"))]
mod wv2shim;

use serde::Serialize;

#[derive(Serialize)]
struct AppInfo {
    hostname: String,
    version: String,
    platform: String,
}

#[tauri::command]
fn app_info(app: tauri::AppHandle) -> AppInfo {
    let hostname = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "GlassShare".into());
    AppInfo {
        hostname,
        version: app.package_info().version.to_string(),
        platform: std::env::consts::OS.into(),
    }
}

#[tauri::command]
fn monitors() -> Vec<input::Monitor> {
    input::monitors()
}

#[tauri::command]
fn window_rect(hwnd: i64) -> Option<input::Rect> {
    input::window_rect(hwnd)
}

#[tauri::command]
fn set_target(target: input::Target) {
    input::set_target(target);
}

#[tauri::command]
fn send_input(ev: input::InputEvent) {
    input::handle(ev);
}

#[tauri::command]
fn send_inputs(evs: Vec<input::InputEvent>) {
    for ev in evs {
        input::handle(ev);
    }
}

#[tauri::command]
fn send_input_on(ev: input::InputEvent, target: input::Target) {
    input::handle_on(ev, target);
}

#[tauri::command]
fn status() -> input::Status {
    input::status()
}

/// Frissítés telepítése: letöltés (Windows beépített curl.exe), majd egy kis segédszkript
/// kicseréli az .exe-t, amint az app bezárult, és újraindítja.
#[tauri::command]
async fn install_update(app: tauri::AppHandle, url: String) -> Result<(), String> {
    if !url.starts_with("https://github.com/") && !url.starts_with("https://objects.githubusercontent.com/") {
        return Err("Csak GitHubról lehet frissíteni".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let tmp_dir = std::env::temp_dir();
    let new_exe = tmp_dir.join(format!("GlassShare-update-{}.exe", std::process::id()));
    let mut cmd = std::process::Command::new("curl.exe");
    cmd.args(["-L", "--fail", "--silent", "--show-error", "-o"]).arg(&new_exe).arg(&url);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().map_err(|e| format!("Letöltés sikertelen: {e}"))?;
    if !out.status.success() {
        return Err(format!("Letöltés sikertelen: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let bytes = std::fs::read(&new_exe).map_err(|e| e.to_string())?;
    if bytes.len() < 1_000_000 || &bytes[..2] != b"MZ" {
        let _ = std::fs::remove_file(&new_exe);
        return Err("A letöltött fájl nem érvényes program".into());
    }
    let script = tmp_dir.join(format!("glassshare-update-{}.cmd", std::process::id()));
    let pid = std::process::id();
    let body = format!(
        "@echo off\r\n:wait\r\ntasklist /FI \"PID eq {pid}\" | find \"{pid}\" >nul && (timeout /t 1 /nobreak >nul & goto wait)\r\n\
         move /Y \"{new}\" \"{exe}\" >nul\r\nstart \"\" \"{exe}\"\r\ndel \"%~f0\"\r\n",
        new = new_exe.display(),
        exe = exe.display()
    );
    std::fs::write(&script, body).map_err(|e| e.to_string())?;
    let mut c = std::process::Command::new("cmd.exe");
    c.arg("/C").arg(&script);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000 | 0x0000_0008); // CREATE_NO_WINDOW | DETACHED_PROCESS
    }
    c.spawn().map_err(|e| e.to_string())?;
    input::release_all();
    app.exit(0);
    Ok(())
}

#[tauri::command]
fn release_all() {
    input::release_all();
}

fn main() {
    input::start_local_watch();
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            app_info, monitors, window_rect, set_target, send_input, send_inputs, send_input_on, status, release_all, install_update
        ])
        .on_window_event(|_w, ev| {
            if let tauri::WindowEvent::Destroyed = ev {
                input::release_all();
            }
        })
        .run(tauri::generate_context!())
        .expect("GlassShare indítása sikertelen");
}

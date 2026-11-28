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

#[tauri::command]
fn release_all() {
    input::release_all();
}

fn main() {
    input::start_local_watch();
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            app_info, monitors, window_rect, set_target, send_input, send_inputs, send_input_on, status, release_all
        ])
        .on_window_event(|_w, ev| {
            if let tauri::WindowEvent::Destroyed = ev {
                input::release_all();
            }
        })
        .run(tauri::generate_context!())
        .expect("GlassShare indítása sikertelen");
}

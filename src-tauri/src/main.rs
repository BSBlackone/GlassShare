// GlassShare – Tauri (Rust) háttér
// Natív motor (gs-native): DXGI rögzítés, hardveres H.264 (Media Foundation), WASAPI hang, saját WebRTC küldő.
// Tartalékként a WebView2 beépített WebRTC-je is használható. A Rust oldal végzi a távvezérlést is.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod input;
#[cfg(all(windows, target_env = "gnu"))]
mod wv2shim;

use serde::Serialize;
use std::sync::{Arc, OnceLock};
use tauri::Emitter;

/* ---------- napló (%LOCALAPPDATA%\GlassShare\glassshare.log) a natív motor hibáihoz ---------- */
struct FileLog(std::sync::Mutex<Option<std::fs::File>>);
impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info && !m.target().starts_with("webrtc_ice") && !m.target().starts_with("webrtc_mdns")
            || m.level() <= log::Level::Warn
    }
    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        if let Some(f) = self.0.lock().unwrap().as_mut() {
            use std::io::Write;
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let _ = writeln!(f, "{t} {} [{}] {}", r.level(), r.target(), r.args());
        }
    }
    fn flush(&self) {}
}
fn init_log() {
    let dir = std::env::var("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir()).join("GlassShare");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("glassshare.log");
    // ne nőjön végtelenre
    if std::fs::metadata(&path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    let f = std::fs::OpenOptions::new().create(true).append(true).open(path).ok();
    static LOG: OnceLock<FileLog> = OnceLock::new();
    let l = LOG.get_or_init(|| FileLog(std::sync::Mutex::new(f)));
    if log::set_logger(l).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

/* ---------- natív motor ---------- */
struct TauriEmit(tauri::AppHandle);
impl gs_native::Emit for TauriEmit {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        let _ = self.0.emit(event, payload);
    }
}
static ENGINE: OnceLock<Arc<gs_native::Engine>> = OnceLock::new();
fn engine(app: &tauri::AppHandle) -> Arc<gs_native::Engine> {
    ENGINE
        .get_or_init(|| Arc::new(gs_native::Engine::new(tokio::runtime::Handle::current(), Arc::new(TauriEmit(app.clone())))))
        .clone()
}

#[tauri::command]
async fn native_start(app: tauri::AppHandle, cfg: gs_native::Config) -> Result<serde_json::Value, String> {
    let eng = engine(&app);
    let mons: Vec<gs_native::MonRect> = input::monitors()
        .into_iter()
        .map(|m| gs_native::MonRect { id: m.id, x: m.rect.x, y: m.rect.y, w: m.rect.w, h: m.rect.h, primary: m.primary })
        .collect();
    log::info!("natív indítás: {:?}, monitorok: {:?}", cfg, mons);
    let r = tauri::async_runtime::spawn_blocking(move || eng.start(cfg, mons)).await.map_err(|e| e.to_string())?;
    match &r {
        Ok(v) => log::info!("natív motor elindult: {v}"),
        Err(e) => log::warn!("natív motor hiba: {e}"),
    }
    r
}
#[tauri::command]
async fn native_stop(app: tauri::AppHandle) {
    engine(&app).stop().await;
}
#[tauri::command]
async fn native_offer(app: tauri::AppHandle, viewer: String, ice: Vec<gs_native::IceServer>, mon: u32, restart: bool) -> Result<String, String> {
    engine(&app).offer(viewer, ice, mon, restart).await
}
#[tauri::command]
async fn native_answer(app: tauri::AppHandle, viewer: String, sdp: String) -> Result<(), String> {
    engine(&app).answer(&viewer, sdp).await
}
#[tauri::command]
async fn native_candidate(app: tauri::AppHandle, viewer: String, candidate: gs_native::RTCIceCandidateInit) -> Result<(), String> {
    engine(&app).candidate(&viewer, candidate).await
}
#[tauri::command]
async fn native_close(app: tauri::AppHandle, viewer: String) {
    engine(&app).close(&viewer).await;
}
#[tauri::command]
async fn native_send(app: tauri::AppHandle, viewer: String, label: String, data: String) -> Result<(), String> {
    engine(&app).send(&viewer, &label, data).await
}
#[tauri::command]
async fn native_source(app: tauri::AppHandle, viewer: String, mon: u32) -> Result<(), String> {
    engine(&app).set_source(&viewer, mon).await
}
#[tauri::command]
async fn native_stats(app: tauri::AppHandle, viewer: String) -> Result<serde_json::Value, String> {
    engine(&app).stats(&viewer).await
}
#[tauri::command]
async fn native_config(app: tauri::AppHandle, bitrate: u32, fps: u32) {
    engine(&app).set_config(bitrate, fps);
}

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
    init_log();
    input::start_local_watch();
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            app_info, monitors, window_rect, set_target, send_input, send_inputs, send_input_on, status, release_all, install_update,
            native_start, native_stop, native_offer, native_answer, native_candidate, native_close, native_send, native_source, native_stats, native_config
        ])
        .on_window_event(|_w, ev| {
            if let tauri::WindowEvent::Destroyed = ev {
                input::release_all();
            }
        })
        .run(tauri::generate_context!())
        .expect("GlassShare indítása sikertelen");
}

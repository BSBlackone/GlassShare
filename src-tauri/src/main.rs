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

// a néző mikrofonja (böngészős motorral futó fő gépnél a JS adja át a csomagokat)
#[tauri::command]
fn mic_packet(data: Vec<u8>) {
    gs_native::mic::push(&data);
}
#[tauri::command]
fn mic_status() -> serde_json::Value {
    gs_native::mic::status()
}
/// csak a VB-Audio letöltőoldalát nyitjuk meg
#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    if !url.starts_with("https://vb-audio.com/") {
        return Err("nem engedélyezett cím".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer.exe").arg(&url).creation_flags(0x0800_0000).spawn().map_err(|e| e.to_string())?;
    }
    Ok(())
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

/// Frissítés telepítése: letöltés (Windows beépített curl.exe) a program mellé, majd csere.
/// A futó .exe-t a Windows nem engedi felülírni, de átnevezni igen: GlassShare.exe → GlassShare.old.exe,
/// az új fájl → GlassShare.exe, végül az új verzió elindul, a régi kilép. (A .old fájlt a következő indulás törli.)
#[tauri::command]
async fn install_update(app: tauri::AppHandle, url: String) -> Result<(), String> {
    if !url.starts_with("https://github.com/") && !url.starts_with("https://objects.githubusercontent.com/") {
        return Err("Csak GitHubról lehet frissíteni".into());
    }
    let r = tauri::async_runtime::spawn_blocking(move || do_update(&url)).await.map_err(|e| e.to_string())?;
    match r {
        Ok(exe) => {
            log::info!("frissítés: új verzió indítása: {}", exe.display());
            let mut c = std::process::Command::new(&exe);
            c.current_dir(exe.parent().unwrap_or(std::path::Path::new(".")));
            if let Err(e) = c.spawn() {
                log::warn!("frissítés: az új verzió nem indult el: {e}");
                return Err(format!("A frissítés feltelepült, de nem sikerült elindítani: {e}. Indítsd el kézzel."));
            }
            input::release_all();
            app.exit(0);
            Ok(())
        }
        Err(e) => {
            log::warn!("frissítés sikertelen: {e}");
            Err(e)
        }
    }
}

fn do_update(url: &str) -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = std::fs::canonicalize(&exe).map(|p| {
        // a \\?\ előtagot levágjuk, hogy a cmd/Explorer is értse
        let s = p.display().to_string();
        std::path::PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
    }).unwrap_or(exe);
    let dir = exe.parent().ok_or("ismeretlen programmappa")?.to_path_buf();
    let name = exe.file_name().ok_or("ismeretlen programnév")?.to_string_lossy().to_string();
    let stem = name.trim_end_matches(".exe").trim_end_matches(".EXE").to_string();
    let new_exe = dir.join(format!("{stem}.new.exe"));
    let old_exe = dir.join(format!("{stem}.old.exe"));
    log::info!("frissítés: {url} → {}", new_exe.display());
    let _ = std::fs::remove_file(&new_exe);
    let mut cmd = std::process::Command::new("curl.exe");
    cmd.args(["-L", "--fail", "--silent", "--show-error", "--retry", "2", "-o"]).arg(&new_exe).arg(url);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().map_err(|e| format!("Letöltés sikertelen (curl.exe): {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&new_exe);
        return Err(format!("Letöltés sikertelen: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let bytes = std::fs::read(&new_exe).map_err(|e| format!("A letöltött fájl nem olvasható (írható a programmappa?): {e}"))?;
    if bytes.len() < 1_000_000 || &bytes[..2] != b"MZ" {
        let _ = std::fs::remove_file(&new_exe);
        return Err("A letöltött fájl nem érvényes program".into());
    }
    log::info!("frissítés: letöltve {} bájt", bytes.len());
    let _ = std::fs::remove_file(&old_exe);
    std::fs::rename(&exe, &old_exe).map_err(|e| {
        let _ = std::fs::remove_file(&new_exe);
        format!("A régi verziót nem sikerült félretenni: {e}")
    })?;
    if let Err(e) = std::fs::rename(&new_exe, &exe) {
        // visszaállítás
        let _ = std::fs::rename(&old_exe, &exe);
        return Err(format!("Az új verziót nem sikerült a helyére tenni: {e}"));
    }
    log::info!("frissítés: csere kész");
    Ok(exe)
}

/// induláskor a korábbi frissítésből megmaradt régi .exe törlése
fn cleanup_old_update() {
    if let Ok(exe) = std::env::current_exe() {
        if let (Some(dir), Some(name)) = (exe.parent(), exe.file_name()) {
            let stem = name.to_string_lossy().trim_end_matches(".exe").trim_end_matches(".EXE").to_string();
            for f in [format!("{stem}.old.exe"), format!("{stem}.new.exe")] {
                let p = dir.join(f);
                for _ in 0..20 {
                    if !p.exists() || std::fs::remove_file(&p).is_ok() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            }
        }
    }
}

#[tauri::command]
fn release_all() {
    input::release_all();
}

fn main() {
    init_log();
    std::thread::spawn(cleanup_old_update);
    input::start_local_watch();
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            app_info, monitors, window_rect, set_target, send_input, send_inputs, send_input_on, status, release_all, install_update,
            native_start, native_stop, native_offer, native_answer, native_candidate, native_close, native_send, native_source, native_stats, native_config,
            mic_packet, mic_status, open_url
        ])
        .on_window_event(|_w, ev| {
            if let tauri::WindowEvent::Destroyed = ev {
                input::release_all();
            }
        })
        .run(tauri::generate_context!())
        .expect("GlassShare indítása sikertelen");
}

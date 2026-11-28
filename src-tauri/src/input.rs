// Távvezérlés: bemenet szimulálása Windowson (SendInput), fizikai scan kódokkal,
// így a billentyűzetkiosztástól (pl. magyar) függetlenül pontosan ugyanaz a gomb nyomódik le.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Serialize, Clone, Debug)]
pub struct Monitor {
    pub id: u32,
    pub name: String,
    pub rect: Rect,
    pub primary: bool,
}

#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Target {
    Rect { x: i32, y: i32, w: i32, h: i32 },
    Window { hwnd: i64 },
    None,
}

#[derive(Deserialize, Debug)]
#[serde(tag = "t")]
pub enum InputEvent {
    /// egérmozgás, normalizált (0..1) koordinátákkal a megosztott területen belül
    #[serde(rename = "m")]
    Move { x: f64, y: f64 },
    /// egérgomb le (b: 0 bal, 1 közép, 2 jobb, 3 vissza, 4 előre)
    #[serde(rename = "d")]
    Down { b: u8 },
    #[serde(rename = "u")]
    Up { b: u8 },
    /// görgetés (120 = egy kattanás)
    #[serde(rename = "w")]
    Wheel { dx: i32, dy: i32 },
    /// billentyű (KeyboardEvent.code), d = lenyomva
    #[serde(rename = "k")]
    Key { c: String, d: bool },
    #[serde(rename = "rel")]
    ReleaseAll,
}

struct State {
    target: Target,
    keys: HashSet<String>,
    buttons: HashSet<u8>,
}

static STATE: LazyLock<Mutex<State>> =
    LazyLock::new(|| Mutex::new(State { target: Target::None, keys: HashSet::new(), buttons: HashSet::new() }));

/// Utolsó *valódi* (nem szimulált) helyi egér/billentyű esemény ideje (ms)
static LAST_LOCAL: AtomicU64 = AtomicU64::new(0);
/// Ennyi ideig a fő gép felhasználója élvez elsőbbséget az utolsó helyi mozdulat után
pub const LOCAL_PRIORITY_MS: u64 = 700;

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}
pub(crate) fn mark_local() {
    LAST_LOCAL.store(now_ms(), Ordering::Relaxed);
}
pub fn local_active() -> bool {
    now_ms().saturating_sub(LAST_LOCAL.load(Ordering::Relaxed)) < LOCAL_PRIORITY_MS
}

/// Helyi bemenet figyelése (alacsony szintű hookok külön szálon)
pub fn start_local_watch() {
    sys::start_hooks();
}

#[derive(Serialize)]
pub struct Status {
    pub cursor: Option<u32>,
    pub local_active: bool,
}
pub fn status() -> Status {
    Status { cursor: sys::cursor_monitor(), local_active: local_active() }
}

/// Bemenet adott területre (atomikusan: cél + esemény)
pub fn handle_on(ev: InputEvent, t: Target) {
    STATE.lock().unwrap().target = t;
    handle(ev);
}

pub fn set_target(t: Target) {
    STATE.lock().unwrap().target = t;
}

pub fn handle(ev: InputEvent) {
    let mut st = STATE.lock().unwrap();
    // A fő gép felhasználójának elsőbbsége van: amíg helyben mozgatják az egeret / gépelnek,
    // a néző mozdulatait eldobjuk (az elengedéseket viszont mindig átengedjük, hogy semmi ne ragadjon be).
    if local_active() {
        let is_release = matches!(ev, InputEvent::Up { .. } | InputEvent::ReleaseAll | InputEvent::Key { d: false, .. });
        if !is_release {
            release_locked(&mut st);
            return;
        }
    }
    match ev {
        InputEvent::Move { x, y } => {
            if let Some(r) = target_rect(st.target) {
                let px = r.x as f64 + x.clamp(0.0, 1.0) * (r.w - 1).max(0) as f64;
                let py = r.y as f64 + y.clamp(0.0, 1.0) * (r.h - 1).max(0) as f64;
                sys::mouse_move(px.round() as i32, py.round() as i32);
            }
        }
        InputEvent::Down { b } => {
            if b <= 4 && st.buttons.insert(b) {
                sys::mouse_button(b, true);
            }
        }
        InputEvent::Up { b } => {
            if st.buttons.remove(&b) {
                sys::mouse_button(b, false);
            }
        }
        InputEvent::Wheel { dx, dy } => {
            if dy != 0 { sys::wheel(dy.clamp(-2400, 2400), false); }
            if dx != 0 { sys::wheel(dx.clamp(-2400, 2400), true); }
        }
        InputEvent::Key { c, d } => {
            if d {
                // ismétlődő lenyomást (auto-repeat) is továbbítunk, ez kell pl. a nyilak nyomva tartásához
                st.keys.insert(c.clone());
                sys::key(&c, true);
            } else if st.keys.remove(&c) {
                sys::key(&c, false);
            }
        }
        InputEvent::ReleaseAll => release_locked(&mut st),
    }
}

pub fn release_all() {
    let mut st = STATE.lock().unwrap();
    release_locked(&mut st);
}

fn release_locked(st: &mut State) {
    for c in st.keys.drain() {
        sys::key(&c, false);
    }
    for b in st.buttons.drain() {
        sys::mouse_button(b, false);
    }
}

fn target_rect(t: Target) -> Option<Rect> {
    match t {
        Target::Rect { x, y, w, h } => Some(Rect { x, y, w, h }),
        Target::Window { hwnd } => window_rect(hwnd),
        Target::None => monitors().into_iter().find(|m| m.primary).map(|m| m.rect),
    }
}

pub fn monitors() -> Vec<Monitor> {
    sys::monitors()
}

pub fn window_rect(hwnd: i64) -> Option<Rect> {
    sys::window_rect(hwnd)
}

/// KeyboardEvent.code -> (scan kód, kiterjesztett-e)
fn scan_code(code: &str) -> Option<(u16, bool)> {
    let s = match code {
        "Escape" => (0x01, false),
        "Digit1" => (0x02, false), "Digit2" => (0x03, false), "Digit3" => (0x04, false), "Digit4" => (0x05, false),
        "Digit5" => (0x06, false), "Digit6" => (0x07, false), "Digit7" => (0x08, false), "Digit8" => (0x09, false),
        "Digit9" => (0x0A, false), "Digit0" => (0x0B, false),
        "Minus" => (0x0C, false), "Equal" => (0x0D, false), "Backspace" => (0x0E, false), "Tab" => (0x0F, false),
        "KeyQ" => (0x10, false), "KeyW" => (0x11, false), "KeyE" => (0x12, false), "KeyR" => (0x13, false),
        "KeyT" => (0x14, false), "KeyY" => (0x15, false), "KeyU" => (0x16, false), "KeyI" => (0x17, false),
        "KeyO" => (0x18, false), "KeyP" => (0x19, false), "BracketLeft" => (0x1A, false), "BracketRight" => (0x1B, false),
        "Enter" => (0x1C, false), "ControlLeft" => (0x1D, false),
        "KeyA" => (0x1E, false), "KeyS" => (0x1F, false), "KeyD" => (0x20, false), "KeyF" => (0x21, false),
        "KeyG" => (0x22, false), "KeyH" => (0x23, false), "KeyJ" => (0x24, false), "KeyK" => (0x25, false),
        "KeyL" => (0x26, false), "Semicolon" => (0x27, false), "Quote" => (0x28, false), "Backquote" => (0x29, false),
        "ShiftLeft" => (0x2A, false), "Backslash" => (0x2B, false),
        "KeyZ" => (0x2C, false), "KeyX" => (0x2D, false), "KeyC" => (0x2E, false), "KeyV" => (0x2F, false),
        "KeyB" => (0x30, false), "KeyN" => (0x31, false), "KeyM" => (0x32, false),
        "Comma" => (0x33, false), "Period" => (0x34, false), "Slash" => (0x35, false), "ShiftRight" => (0x36, false),
        "NumpadMultiply" => (0x37, false), "AltLeft" => (0x38, false), "Space" => (0x39, false), "CapsLock" => (0x3A, false),
        "F1" => (0x3B, false), "F2" => (0x3C, false), "F3" => (0x3D, false), "F4" => (0x3E, false), "F5" => (0x3F, false),
        "F6" => (0x40, false), "F7" => (0x41, false), "F8" => (0x42, false), "F9" => (0x43, false), "F10" => (0x44, false),
        "NumLock" => (0x45, true), "ScrollLock" => (0x46, false),
        "Numpad7" => (0x47, false), "Numpad8" => (0x48, false), "Numpad9" => (0x49, false), "NumpadSubtract" => (0x4A, false),
        "Numpad4" => (0x4B, false), "Numpad5" => (0x4C, false), "Numpad6" => (0x4D, false), "NumpadAdd" => (0x4E, false),
        "Numpad1" => (0x4F, false), "Numpad2" => (0x50, false), "Numpad3" => (0x51, false), "Numpad0" => (0x52, false),
        "NumpadDecimal" => (0x53, false), "IntlBackslash" => (0x56, false), "F11" => (0x57, false), "F12" => (0x58, false),
        "IntlRo" => (0x73, false), "IntlYen" => (0x7D, false),
        "NumpadEnter" => (0x1C, true), "ControlRight" => (0x1D, true), "NumpadDivide" => (0x35, true),
        "PrintScreen" => (0x37, true), "AltRight" => (0x38, true), "Home" => (0x47, true), "ArrowUp" => (0x48, true),
        "PageUp" => (0x49, true), "ArrowLeft" => (0x4B, true), "ArrowRight" => (0x4D, true), "End" => (0x4F, true),
        "ArrowDown" => (0x50, true), "PageDown" => (0x51, true), "Insert" => (0x52, true), "Delete" => (0x53, true),
        "MetaLeft" | "OSLeft" => (0x5B, true), "MetaRight" | "OSRight" => (0x5C, true), "ContextMenu" => (0x5D, true),
        _ => return None,
    };
    Some(s)
}

/// néhány gomb csak virtuális kóddal küldhető megbízhatóan
fn virtual_key(code: &str) -> Option<u16> {
    Some(match code {
        "Pause" => 0x13,
        "AudioVolumeMute" => 0xAD,
        "AudioVolumeDown" => 0xAE,
        "AudioVolumeUp" => 0xAF,
        "MediaTrackNext" => 0xB0,
        "MediaTrackPrevious" => 0xB1,
        "MediaStop" => 0xB2,
        "MediaPlayPause" => 0xB3,
        _ => return None,
    })
}

#[cfg(windows)]
mod sys {
    use super::{scan_code, virtual_key, Monitor, Rect};
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, TRUE};
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn send(inputs: &[INPUT]) {
        unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
    }

    fn mouse(dx: i32, dy: i32, data: i32, flags: u32) -> INPUT {
        let mut i: INPUT = unsafe { zeroed() };
        i.r#type = INPUT_MOUSE;
        i.Anonymous.mi = MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 };
        i
    }

    pub fn mouse_move(x: i32, y: i32) {
        unsafe {
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2);
            let ax = (((x - vx) as i64 * 65535) / (vw - 1) as i64) as i32;
            let ay = (((y - vy) as i64 * 65535) / (vh - 1) as i64) as i32;
            send(&[mouse(ax, ay, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)]);
        }
    }

    pub fn mouse_button(b: u8, down: bool) {
        let (flags, data) = match (b, down) {
            (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
            (0, false) => (MOUSEEVENTF_LEFTUP, 0),
            (1, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
            (1, false) => (MOUSEEVENTF_MIDDLEUP, 0),
            (2, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
            (2, false) => (MOUSEEVENTF_RIGHTUP, 0),
            (3, true) => (MOUSEEVENTF_XDOWN, XBUTTON1 as i32),
            (3, false) => (MOUSEEVENTF_XUP, XBUTTON1 as i32),
            (4, true) => (MOUSEEVENTF_XDOWN, XBUTTON2 as i32),
            (4, false) => (MOUSEEVENTF_XUP, XBUTTON2 as i32),
            _ => return,
        };
        send(&[mouse(0, 0, data, flags)]);
    }

    pub fn wheel(delta: i32, horizontal: bool) {
        send(&[mouse(0, 0, delta, if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL })]);
    }

    pub fn key(code: &str, down: bool) {
        let mut i: INPUT = unsafe { zeroed() };
        i.r#type = INPUT_KEYBOARD;
        if let Some((scan, ext)) = scan_code(code) {
            let mut flags = KEYEVENTF_SCANCODE;
            if ext { flags |= KEYEVENTF_EXTENDEDKEY; }
            if !down { flags |= KEYEVENTF_KEYUP; }
            i.Anonymous.ki = KEYBDINPUT { wVk: 0, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 };
        } else if let Some(vk) = virtual_key(code) {
            let flags = if down { 0 } else { KEYEVENTF_KEYUP };
            i.Anonymous.ki = KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 };
        } else {
            return;
        }
        send(&[i]);
    }

    // ---- helyi bemenet figyelése ----
    unsafe extern "system" fn ll_mouse(code: i32, wp: usize, lp: isize) -> isize {
        if code >= 0 {
            let info = &*(lp as *const MSLLHOOKSTRUCT);
            if info.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) == 0 { super::mark_local(); }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wp, lp)
    }
    unsafe extern "system" fn ll_kbd(code: i32, wp: usize, lp: isize) -> isize {
        if code >= 0 {
            let info = &*(lp as *const KBDLLHOOKSTRUCT);
            if info.flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED) == 0 { super::mark_local(); }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wp, lp)
    }
    pub fn start_hooks() {
        std::thread::spawn(|| unsafe {
            let hm = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
            let m = SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse), hm, 0);
            let k = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_kbd), hm, 0);
            let mut msg: MSG = zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !m.is_null() { UnhookWindowsHookEx(m); }
            if !k.is_null() { UnhookWindowsHookEx(k); }
        });
    }

    pub fn cursor_monitor() -> Option<u32> {
        unsafe {
            let mut p: POINT = zeroed();
            if GetCursorPos(&mut p) == 0 { return None; }
            monitors().iter().find(|m| p.x >= m.rect.x && p.x < m.rect.x + m.rect.w && p.y >= m.rect.y && p.y < m.rect.y + m.rect.h).map(|m| m.id)
        }
    }

    unsafe extern "system" fn enum_cb(hmon: HMONITOR, _hdc: HDC, _r: *mut RECT, data: LPARAM) -> BOOL {
        let list = &mut *(data as *mut Vec<Monitor>);
        let mut info: MONITORINFOEXW = zeroed();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut info as *mut _ as *mut _) != 0 {
            let r = info.monitorInfo.rcMonitor;
            let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
            let name = String::from_utf16_lossy(&info.szDevice[..len]).replace("\\\\.\\", "");
            list.push(Monitor {
                id: list.len() as u32,
                name,
                rect: Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top },
                primary: info.monitorInfo.dwFlags & 1 != 0,
            });
        }
        TRUE
    }

    pub fn monitors() -> Vec<Monitor> {
        let mut list: Vec<Monitor> = Vec::new();
        unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(enum_cb), &mut list as *mut _ as LPARAM) };
        list
    }

    pub fn window_rect(hwnd: i64) -> Option<Rect> {
        unsafe {
            let h = hwnd as isize as HWND;
            if IsWindow(h) == 0 { return None; }
            let mut r: RECT = zeroed();
            let ok = DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut r as *mut _ as *mut _, size_of::<RECT>() as u32) == 0
                || GetWindowRect(h, &mut r) != 0;
            if !ok { return None; }
            Some(Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top })
        }
    }
}

#[cfg(not(windows))]
mod sys {
    // Más rendszereken (fejlesztéshez) a távvezérlés nem csinál semmit.
    use super::{Monitor, Rect};
    pub fn mouse_move(_x: i32, _y: i32) {}
    pub fn mouse_button(_b: u8, _down: bool) {}
    pub fn wheel(_d: i32, _h: bool) {}
    pub fn key(_c: &str, _down: bool) { let _ = (super::scan_code(_c), super::virtual_key(_c)); }
    pub fn monitors() -> Vec<Monitor> {
        vec![Monitor { id: 0, name: "DISPLAY1".into(), rect: Rect { x: 0, y: 0, w: 1920, h: 1080 }, primary: true }]
    }
    pub fn window_rect(_h: i64) -> Option<Rect> { None }
    pub fn start_hooks() {}
    pub fn cursor_monitor() -> Option<u32> { Some(0) }
}

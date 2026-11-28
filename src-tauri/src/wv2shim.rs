// A WebView2Loader.dll beágyazása az .exe-be, hogy a program egyetlen fájlként is fusson.
// Az első használatkor kiírjuk a %LOCALAPPDATA%\GlassShare mappába, és onnan töltjük be.
#![allow(non_upper_case_globals, non_snake_case)]
use std::ffi::c_void;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

static DLL_BYTES: &[u8] = include_bytes!("WebView2Loader.dll");
const E_FAIL: i32 = 0x80004005u32 as i32;

type CreateEnvFn = unsafe extern "system" fn(*const u16, *const u16, *mut c_void, *mut c_void) -> i32;
type GetVerFn = unsafe extern "system" fn(*const u16, *mut *mut u16) -> i32;

fn loader() -> Option<HMODULE> {
    static H: OnceLock<usize> = OnceLock::new();
    let h = *H.get_or_init(|| {
        let mut candidates = Vec::new();
        // 1) ha a DLL az .exe mellett van, azt használjuk
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() { candidates.push(dir.join("WebView2Loader.dll")); }
        }
        // 2) különben kiírjuk a beágyazott példányt
        let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let dir = base.join("GlassShare");
        let target = dir.join(format!("WebView2Loader-{}.dll", DLL_BYTES.len()));
        if !target.is_file() || std::fs::metadata(&target).map(|m| m.len() as usize != DLL_BYTES.len()).unwrap_or(true) {
            let _ = std::fs::create_dir_all(&dir);
            let tmp = dir.join(format!("WebView2Loader-{}.tmp", std::process::id()));
            if std::fs::write(&tmp, DLL_BYTES).is_ok() { let _ = std::fs::rename(&tmp, &target); }
        }
        candidates.push(target);
        for p in candidates {
            if !p.is_file() { continue; }
            let w: Vec<u16> = p.as_os_str().encode_wide_compat();
            let h = unsafe { LoadLibraryW(w.as_ptr()) };
            if !h.is_null() { return h as usize; }
        }
        0
    });
    if h == 0 { None } else { Some(h as HMODULE) }
}

trait EncodeWide { fn encode_wide_compat(&self) -> Vec<u16>; }
impl EncodeWide for std::ffi::OsStr {
    fn encode_wide_compat(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().chain(std::iter::once(0)).collect()
    }
}

#[no_mangle]
pub unsafe extern "system" fn CreateCoreWebView2EnvironmentWithOptions(a: *const u16, b: *const u16, c: *mut c_void, d: *mut c_void) -> i32 { create_env(a, b, c, d) }
#[no_mangle]
pub unsafe extern "system" fn GetAvailableCoreWebView2BrowserVersionString(a: *const u16, out: *mut *mut u16) -> i32 { get_version(a, out) }

unsafe extern "system" fn create_env(a: *const u16, b: *const u16, c: *mut c_void, d: *mut c_void) -> i32 {
    match loader().and_then(|h| GetProcAddress(h, b"CreateCoreWebView2EnvironmentWithOptions\0".as_ptr())) {
        Some(f) => std::mem::transmute::<_, CreateEnvFn>(f)(a, b, c, d),
        None => E_FAIL,
    }
}

unsafe extern "system" fn get_version(a: *const u16, out: *mut *mut u16) -> i32 {
    match loader().and_then(|h| GetProcAddress(h, b"GetAvailableCoreWebView2BrowserVersionString\0".as_ptr())) {
        Some(f) => std::mem::transmute::<_, GetVerFn>(f)(a, out),
        None => E_FAIL,
    }
}

// Az import-táblabeli bejegyzések helyett ezeket a mutatókat használja a linker,
// így az .exe nem függ közvetlenül a WebView2Loader.dll-től.
#[no_mangle]
#[used]
pub static __imp_CreateCoreWebView2EnvironmentWithOptions: CreateEnvFn = create_env;
#[no_mangle]
#[used]
pub static __imp_GetAvailableCoreWebView2BrowserVersionString: GetVerFn = get_version;

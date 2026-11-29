//! DXGI Desktop Duplication: a monitor képe közvetlenül a videókártyáról, egérmutatóval együtt,
//! majd GPU-n NV12-re konvertálva (D3D11 Video Processor) a hardveres kódolónak.

use super::mfenc::MfEncoder;
use super::{hr_msg, Sink};
use crate::h264::{bgra_to_i420, nv12_to_i420, out_size, ParamSets, SoftEncoder};
use crate::{Config, EncodedFrame, MonRect, PipeCtl};
use std::mem::ManuallyDrop;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use windows::core::{Interface, Result as WinResult};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::DeleteObject;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn start_video(mon: MonRect, cfg: &Config, ctl: Arc<PipeCtl>, tx: broadcast::Sender<Arc<EncodedFrame>>) -> Result<String, String> {
    let (rtx, rrx) = mpsc::channel::<Result<String, String>>();
    let cfg = cfg.clone();
    std::thread::Builder::new()
        .name(format!("gs-capture-{}", mon.id))
        .spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                windows::Win32::Media::timeBeginPeriod(1);
            }
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(mon, &cfg, ctl.clone(), tx, &rtx)));
            if r.is_err() {
                let _ = rtx.send(Err("belső hiba a rögzítőben".into()));
                ctl.stop.store(true, Ordering::SeqCst);
            }
        })
        .map_err(|e| e.to_string())?;
    rrx.recv_timeout(Duration::from_secs(15)).map_err(|_| "a rögzítő nem indult el időben".to_string())?
}

fn tex(dev: &ID3D11Device, w: u32, h: u32, fmt: DXGI_FORMAT, usage: D3D11_USAGE, bind: i32, cpu: i32, misc: i32) -> WinResult<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: fmt,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: usage,
        BindFlags: bind as u32,
        CPUAccessFlags: cpu as u32,
        MiscFlags: misc as u32,
    };
    let mut t = None;
    unsafe { dev.CreateTexture2D(&desc, None, Some(&mut t))? };
    Ok(t.unwrap())
}

struct Output {
    adapter: IDXGIAdapter1,
    output: IDXGIOutput1,
    rect: RECT,
    vendor: u32,
}

fn find_output(mon: &MonRect) -> WinResult<Option<Output>> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let mut all = vec![];
    let mut i = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(i) } {
        i += 1;
        let vendor = unsafe { adapter.GetDesc1() }.map(|d| d.VendorId).unwrap_or(0);
        let mut j = 0;
        while let Ok(out) = unsafe { adapter.EnumOutputs(j) } {
            j += 1;
            let Ok(desc) = (unsafe { out.GetDesc() }) else { continue };
            if !desc.AttachedToDesktop.as_bool() {
                continue;
            }
            let Ok(o1) = out.cast::<IDXGIOutput1>() else { continue };
            all.push(Output { adapter: adapter.clone(), output: o1, rect: desc.DesktopCoordinates, vendor });
        }
    }
    let same = |r: &RECT| r.left == mon.x && r.top == mon.y && r.right - r.left == mon.w && r.bottom - r.top == mon.h;
    if let Some(k) = all.iter().position(|o| same(&o.rect)) {
        return Ok(Some(all.swap_remove(k)));
    }
    // DPI-eltérés esetén: bal felső sarok egyezése, majd fő monitor
    if let Some(k) = all.iter().position(|o| o.rect.left == mon.x && o.rect.top == mon.y) {
        return Ok(Some(all.swap_remove(k)));
    }
    if mon.primary {
        if let Some(k) = all.iter().position(|o| o.rect.left == 0 && o.rect.top == 0) {
            return Ok(Some(all.swap_remove(k)));
        }
    }
    Ok(None)
}

fn create_device(adapter: &IDXGIAdapter1) -> WinResult<(ID3D11Device, ID3D11DeviceContext, bool)> {
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1];
    for video in [true, false] {
        let mut flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        if video {
            flags |= D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        }
        let mut dev = None;
        let mut ctx = None;
        let r = unsafe { D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), flags, Some(&levels), D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)) };
        if r.is_ok() {
            let dev: ID3D11Device = dev.unwrap();
            if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
                unsafe { let _ = mt.SetMultithreadProtected(true); }
            }
            return Ok((dev, ctx.unwrap(), video));
        }
        if !video {
            r?;
        }
    }
    unreachable!()
}

struct Capture {
    out: Output,
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: Option<IDXGIOutputDuplication>,
    w: u32,
    h: u32,
    desk: ID3D11Texture2D,
    comp: ID3D11Texture2D,
    gdi: bool,
    cursor: (isize, i32, i32),
}

impl Capture {
    fn new(mon: &MonRect) -> Result<(Capture, bool), String> {
        let out = find_output(mon).map_err(|e| hr_msg(&e))?.ok_or("a monitor nem található a DXGI kimenetek között")?;
        let (dev, ctx, video) = create_device(&out.adapter).map_err(|e| format!("D3D11 eszköz: {}", hr_msg(&e)))?;
        let dup = duplicate(&out.output, &dev).map_err(|e| format!("képernyő-duplikálás: {}", hr_msg(&e)))?;
        let dd = unsafe { dup.GetDesc() };
        let (w, h) = (dd.ModeDesc.Width, dd.ModeDesc.Height);
        let rt = D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0;
        let desk = tex(&dev, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_USAGE_DEFAULT, rt, 0, 0).map_err(|e| hr_msg(&e))?;
        let (comp, gdi) = match tex(&dev, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_USAGE_DEFAULT, rt, 0, D3D11_RESOURCE_MISC_GDI_COMPATIBLE.0) {
            Ok(t) => (t, true),
            Err(_) => (tex(&dev, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_USAGE_DEFAULT, rt, 0, 0).map_err(|e| hr_msg(&e))?, false),
        };
        Ok((Capture { out, dev, ctx, dup: Some(dup), w, h, desk, comp, gdi, cursor: (0, 0, 0) }, video))
    }

    fn reopen(&mut self) -> bool {
        self.dup = None;
        match duplicate(&self.out.output, &self.dev) {
            Ok(d) => {
                let dd = unsafe { d.GetDesc() };
                if dd.ModeDesc.Width != self.w || dd.ModeDesc.Height != self.h {
                    // felbontás-váltás: a rögzítőt újra kell indítani
                    return false;
                }
                self.dup = Some(d);
                true
            }
            Err(_) => true,
        }
    }

    /// új képkocka várása; (asztal frissült, egér frissült)
    fn acquire(&mut self, timeout_ms: u32) -> Result<(bool, bool), bool> {
        let Some(dup) = self.dup.clone() else {
            std::thread::sleep(Duration::from_millis(timeout_ms.max(5) as u64));
            return if self.reopen() { Ok((false, false)) } else { Err(true) };
        };
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        match unsafe { dup.AcquireNextFrame(timeout_ms, &mut info, &mut res) } {
            Ok(()) => {
                let desk_upd = info.LastPresentTime != 0 && info.AccumulatedFrames > 0;
                if desk_upd {
                    if let Some(r) = &res {
                        if let Ok(t) = r.cast::<ID3D11Texture2D>() {
                            unsafe { self.ctx.CopyResource(&self.desk, &t) };
                        }
                    }
                }
                drop(res);
                unsafe { let _ = dup.ReleaseFrame(); }
                Ok((desk_upd, info.LastMouseUpdateTime != 0))
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => Ok((false, false)),
            Err(_) => {
                // ACCESS_LOST (pl. UAC, zárolás, felbontás-váltás) → újranyitás
                if self.reopen() {
                    Ok((true, false))
                } else {
                    Err(true)
                }
            }
        }
    }

    /// az asztal + egérmutató összeállítása a "comp" textúrába
    fn compose(&mut self) {
        unsafe { self.ctx.CopyResource(&self.comp, &self.desk) };
        if !self.gdi {
            return;
        }
        unsafe {
            let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
            if GetCursorInfo(&mut ci).is_err() || (ci.flags.0 & CURSOR_SHOWING.0) == 0 || ci.hCursor.is_invalid() {
                return;
            }
            let r = self.out.rect;
            let (x, y) = (ci.ptScreenPos.x - r.left, ci.ptScreenPos.y - r.top);
            if x < -64 || y < -64 || x > self.w as i32 + 64 || y > self.h as i32 + 64 {
                return;
            }
            let hc = ci.hCursor.0 as isize;
            if self.cursor.0 != hc {
                let mut ii = ICONINFO::default();
                if GetIconInfo(HICON(ci.hCursor.0), &mut ii).is_ok() {
                    if !ii.hbmMask.is_invalid() {
                        let _ = DeleteObject(ii.hbmMask.into());
                    }
                    if !ii.hbmColor.is_invalid() {
                        let _ = DeleteObject(ii.hbmColor.into());
                    }
                    self.cursor = (hc, ii.xHotspot as i32, ii.yHotspot as i32);
                } else {
                    self.cursor = (hc, 0, 0);
                }
            }
            let Ok(surf) = self.comp.cast::<IDXGISurface1>() else { return };
            if let Ok(hdc) = surf.GetDC(false) {
                let _ = DrawIconEx(hdc, x - self.cursor.1, y - self.cursor.2, HICON(ci.hCursor.0), 0, 0, 0, None, DI_NORMAL);
                let _ = surf.ReleaseDC(None);
            }
        }
    }
}

fn duplicate(out: &IDXGIOutput1, dev: &ID3D11Device) -> WinResult<IDXGIOutputDuplication> {
    // a DPI-tudatos (per-monitor v2) folyamatoknak a DuplicateOutput1 kell
    if let Ok(o5) = out.cast::<IDXGIOutput5>() {
        if let Ok(d) = unsafe { o5.DuplicateOutput1(dev, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]) } {
            return Ok(d);
        }
    }
    unsafe { out.DuplicateOutput(dev) }
}

/// GPU-s színkonverzió és méretezés (BGRA → NV12, BT.601 korlátozott tartomány)
struct Vp {
    vctx: ID3D11VideoContext,
    vp: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
    outs: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    idx: usize,
}
impl Vp {
    fn new(cap: &Capture, ow: u32, oh: u32, fps: u32) -> WinResult<Vp> {
        let vdev: ID3D11VideoDevice = cap.dev.cast()?;
        let vctx: ID3D11VideoContext = cap.ctx.cast()?;
        let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
        let cd = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: cap.w,
            InputHeight: cap.h,
            OutputFrameRate: rate,
            OutputWidth: ow,
            OutputHeight: oh,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let en = unsafe { vdev.CreateVideoProcessorEnumerator(&cd)? };
        let vp = unsafe { vdev.CreateVideoProcessor(&en, 0)? };
        let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
        };
        let mut input = None;
        unsafe { vdev.CreateVideoProcessorInputView(&cap.comp, &en, &ivd, Some(&mut input))? };
        let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        let mut outs = vec![];
        for _ in 0..4 {
            let t = tex(&cap.dev, ow, oh, DXGI_FORMAT_NV12, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0, 0, 0)
                .or_else(|_| tex(&cap.dev, ow, oh, DXGI_FORMAT_NV12, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0, 0, 0))?;
            let mut ov = None;
            unsafe { vdev.CreateVideoProcessorOutputView(&t, &en, &ovd, Some(&mut ov))? };
            outs.push((t, ov.unwrap()));
        }
        unsafe {
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            // bemenet: RGB teljes tartomány; kimenet: YCbCr BT.601, 16–235 (ezt feltételezi a WebRTC dekóder is)
            vctx.VideoProcessorSetStreamColorSpace(&vp, 0, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 });
            vctx.VideoProcessorSetOutputColorSpace(&vp, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 1 << 4 });
        }
        Ok(Vp { vctx, vp, input: input.unwrap(), outs, idx: 0 })
    }
    fn blt(&mut self) -> WinResult<ID3D11Texture2D> {
        self.idx = (self.idx + 1) % self.outs.len();
        let (t, ov) = &self.outs[self.idx];
        let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(Some(self.input.clone())), ..Default::default() }];
        let r = unsafe { self.vctx.VideoProcessorBlt(&self.vp, ov, 0, &streams) };
        unsafe { ManuallyDrop::drop(&mut streams[0].pInputSurface) };
        r.map(|_| t.clone())
    }
}

enum Enc {
    Hw(MfEncoder),
    Soft { enc: SoftEncoder, staging: ID3D11Texture2D, nv12: bool, w: u32, h: u32, bufs: (Vec<u8>, Vec<u8>, Vec<u8>) },
}

fn map_read(ctx: &ID3D11DeviceContext, staging: &ID3D11Texture2D, f: impl FnOnce(&[u8], usize)) -> WinResult<()> {
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut m))? };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { staging.GetDesc(&mut desc) };
    let rows = if desc.Format == DXGI_FORMAT_NV12 { desc.Height as usize * 3 / 2 } else { desc.Height as usize };
    let data = unsafe { std::slice::from_raw_parts(m.pData as *const u8, m.RowPitch as usize * rows) };
    f(data, m.RowPitch as usize);
    unsafe { ctx.Unmap(staging, 0) };
    Ok(())
}

fn run(mon: MonRect, cfg: &Config, ctl: Arc<PipeCtl>, tx: broadcast::Sender<Arc<EncodedFrame>>, ready: &mpsc::Sender<Result<String, String>>) {
    let (mut cap, video) = match Capture::new(&mon) {
        Ok(c) => c,
        Err(e) => {
            let _ = ready.send(Err(format!("DXGI rögzítés: {e}")));
            return;
        }
    };
    let fps0 = ctl.fps.load(Ordering::Relaxed);
    let (mut ow, mut oh) = out_size(cap.w, cap.h, cfg.max_height);
    let mut vp = if video { Vp::new(&cap, ow, oh, fps0).map_err(|e| log::warn!("Video Processor: {}", hr_msg(&e))).ok() } else { None };
    if vp.is_none() {
        // GPU-s konverzió nélkül nem méretezünk
        ow = cap.w & !1;
        oh = cap.h & !1;
    }
    ctl.set_size(ow, oh);
    let sink = Arc::new(Sink { tx, ctl: ctl.clone(), ps: Mutex::new(ParamSets::default()) });
    let mut bitrate = ctl.bitrate.load(Ordering::Relaxed);
    let mut errors = vec![];
    let mut enc = None;
    if vp.is_some() {
        match MfEncoder::new(&cap.dev, cap.out.vendor, ow, oh, fps0, bitrate, sink.clone()) {
            Ok(e) => enc = Some(Enc::Hw(e)),
            Err(e) => errors.push(e),
        }
    }
    if enc.is_none() && vp.is_some() && oh > 1080 {
        // szoftveres kódolásnál legfeljebb 1080p, különben a processzor nem bírja a folyamatos FPS-t
        let (w2, h2) = out_size(cap.w, cap.h, 1080);
        if let Ok(v2) = Vp::new(&cap, w2, h2, fps0) {
            vp = Some(v2);
            ow = w2;
            oh = h2;
            ctl.set_size(ow, oh);
        }
    }
    if enc.is_none() {
        let nv12 = vp.is_some();
        let staging = if nv12 {
            tex(&cap.dev, ow, oh, DXGI_FORMAT_NV12, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0, 0)
        } else {
            tex(&cap.dev, cap.w, cap.h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0, 0)
        };
        match (staging, SoftEncoder::new(bitrate, fps0)) {
            (Ok(staging), Ok(e)) => enc = Some(Enc::Soft { enc: e, staging, nv12, w: ow, h: oh, bufs: (vec![], vec![], vec![]) }),
            (Err(e), _) => errors.push(hr_msg(&e)),
            (_, Err(e)) => errors.push(e),
        }
    }
    let Some(mut enc) = enc else {
        let _ = ready.send(Err(format!("nincs használható kódoló: {}", errors.join("; "))));
        return;
    };
    let name = match &enc {
        Enc::Hw(e) => format!("{} (hardveres)", e.name),
        Enc::Soft { .. } => "OpenH264 (szoftveres)".to_string(),
    };
    if !errors.is_empty() {
        log::warn!("hardveres kódoló nem indult: {}", errors.join("; "));
    }
    let _ = ready.send(Ok(name));

    let t0 = Instant::now();
    let mut last_enc = Instant::now() - Duration::from_secs(1);
    let mut dirty = true;
    let mut idle = true;
    let mut err_count = 0u32;
    while !ctl.stop.load(Ordering::Relaxed) {
        if ctl.subs.load(Ordering::Relaxed) == 0 {
            std::thread::sleep(Duration::from_millis(15));
            idle = true;
            continue;
        }
        if idle {
            idle = false;
            dirty = true;
            ctl.force_key.store(true, Ordering::Relaxed);
        }
        let fps = ctl.fps.load(Ordering::Relaxed).clamp(5, 240);
        let interval = Duration::from_secs_f64(1.0 / fps as f64);
        // álló képnél is legalább ~30 FPS, hogy a néző oldali puffer ne nőjön meg
        let keepalive = Duration::from_secs_f64(1.0 / (fps.min(30)) as f64);
        let since = last_enc.elapsed();
        let wait = if dirty { interval.saturating_sub(since) } else { keepalive.saturating_sub(since) };
        if wait.is_zero() {
            last_enc = Instant::now();
            dirty = false;
            cap.compose();
            let key = ctl.force_key.swap(false, Ordering::Relaxed);
            let b = ctl.bitrate.load(Ordering::Relaxed);
            let ts = t0.elapsed();
            let res: Result<(), String> = match &mut enc {
                Enc::Hw(e) => {
                    if b != bitrate {
                        e.set_bitrate(b);
                        bitrate = b;
                    }
                    e.set_fps(fps);
                    match vp.as_mut().unwrap().blt() {
                        Ok(t) => e.submit(&t, ts, key),
                        Err(err) => Err(hr_msg(&err)),
                    }
                }
                Enc::Soft { enc: se, staging, nv12, w, h, bufs } => {
                    if b != bitrate {
                        se.set_bitrate(b);
                        bitrate = b;
                    }
                    let (w, h) = (*w as usize, *h as usize);
                    let src = if *nv12 { vp.as_mut().unwrap().blt().map_err(|e| hr_msg(&e)) } else { Ok(cap.comp.clone()) };
                    match src {
                        Ok(src) => {
                            unsafe { cap.ctx.CopyResource(&*staging, &src) };
                            let (y, u, v) = bufs;
                            let nv = *nv12;
                            let r = map_read(&cap.ctx, staging, |data, pitch| {
                                if nv {
                                    nv12_to_i420(data, pitch, h, w, h, y, u, v)
                                } else {
                                    bgra_to_i420(data, pitch, w, h, y, u, v)
                                }
                            });
                            match r {
                                Ok(()) => se.encode(y, u, v, w, h, key).map(|d| sink.deliver(d)),
                                Err(e) => Err(hr_msg(&e)),
                            }
                        }
                        Err(e) => Err(e),
                    }
                }
            };
            if let Err(e) = res {
                err_count += 1;
                if err_count <= 20 {
                    log::warn!("kódolási hiba: {e}");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            continue;
        }
        let ms = (wait.as_secs_f64() * 1000.0).ceil() as u32;
        match cap.acquire(ms.max(1)) {
            Ok((desk, mouse)) => {
                if desk {
                    ctl.cap_frames.fetch_add(1, Ordering::Relaxed);
                }
                if desk || mouse {
                    dirty = true;
                }
            }
            Err(_) => {
                // felbontás megváltozott: újraindítjuk a rögzítőt ugyanazzal a kódolóval nem lehet → leállunk,
                // a motor a következő indításkor újra felépíti (a felület hibát jelez)
                log::warn!("a monitor felbontása megváltozott, a rögzítés leáll");
                ctl.stop.store(true, Ordering::SeqCst);
            }
        }
    }
    drop(enc);
}

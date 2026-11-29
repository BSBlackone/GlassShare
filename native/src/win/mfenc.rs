//! Hardveres H.264 kódolás Media Foundation-nel (NVIDIA NVENC / AMD AMF / Intel QSV MFT-k),
//! alacsony késleltetésű módban, B-képkockák nélkül, CBR bitrátával, kulcskocka igény szerint.

use super::{hr_msg, SendBox, Sink};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use windows::core::{Interface, GUID};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};

fn var_u32(v: u32) -> VARIANT {
    let mut x = VARIANT::default();
    unsafe {
        (*x.Anonymous.Anonymous).vt = VT_UI4;
        (*x.Anonymous.Anonymous).Anonymous.ulVal = v;
    }
    x
}
fn var_bool(v: bool) -> VARIANT {
    let mut x = VARIANT::default();
    unsafe {
        (*x.Anonymous.Anonymous).vt = VT_BOOL;
        (*x.Anonymous.Anonymous).Anonymous.boolVal = windows::Win32::Foundation::VARIANT_BOOL(if v { -1 } else { 0 });
    }
    x
}

pub struct MfEncoder {
    mft: SendBox<IMFTransform>,
    codec: Option<SendBox<ICodecAPI>>,
    _mgr: Option<SendBox<IMFDXGIDeviceManager>>,
    need: Arc<(Mutex<i32>, Condvar)>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub name: String,
    fps: u32,
}

fn alloc_string(act: &IMFActivate, key: &GUID) -> Option<String> {
    unsafe {
        let mut p = windows::core::PWSTR::null();
        let mut n = 0u32;
        act.GetAllocatedString(key, &mut p, &mut n).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

impl MfEncoder {
    pub fn new(dev: &ID3D11Device, vendor: u32, w: u32, h: u32, fps: u32, bitrate: u32, sink: Arc<Sink>) -> Result<MfEncoder, String> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| format!("MFStartup: {}", hr_msg(&e)))? };
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let mut pp: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut n = 0u32;
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
                Some(&input),
                Some(&output),
                &mut pp,
                &mut n,
            )
            .map_err(|e| format!("MFTEnumEx: {}", hr_msg(&e)))?;
        }
        let mut acts: Vec<IMFActivate> = vec![];
        if !pp.is_null() {
            unsafe {
                for a in std::slice::from_raw_parts_mut(pp, n as usize) {
                    if let Some(x) = a.take() {
                        acts.push(x);
                    }
                }
                CoTaskMemFree(Some(pp as *const _));
            }
        }
        if acts.is_empty() {
            return Err("nincs hardveres H.264 kódoló".into());
        }
        // a rögzítő videókártyájához tartozó kódoló előre
        let ven = format!("VEN_{vendor:04X}");
        acts.sort_by_key(|a| alloc_string(a, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute).map(|v| !v.eq_ignore_ascii_case(&ven)).unwrap_or(true));
        let mut errs = vec![];
        for act in acts {
            let name = alloc_string(&act, &MFT_FRIENDLY_NAME_Attribute).unwrap_or_else(|| "Hardveres H.264".into());
            match Self::init(&act, dev, w, h, fps, bitrate, sink.clone(), name.clone()) {
                Ok(e) => return Ok(e),
                Err(e) => errs.push(format!("{name}: {e}")),
            }
            unsafe { let _ = act.ShutdownObject(); }
        }
        Err(errs.join("; "))
    }

    #[allow(clippy::too_many_arguments)]
    fn init(act: &IMFActivate, dev: &ID3D11Device, w: u32, h: u32, fps: u32, bitrate: u32, sink: Arc<Sink>, name: String) -> Result<MfEncoder, String> {
        let e = |x: windows::core::Error| hr_msg(&x);
        unsafe {
            let mft: IMFTransform = act.ActivateObject().map_err(e)?;
            let attrs = mft.GetAttributes().map_err(e)?;
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 0 {
                return Err("nem aszinkron MFT".into());
            }
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).map_err(e)?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                return Err("nem D3D11-képes".into());
            }
            let mut token = 0u32;
            let mut mgr = None;
            MFCreateDXGIDeviceManager(&mut token, &mut mgr).map_err(e)?;
            let mgr = mgr.unwrap();
            mgr.ResetDevice(dev, token).map_err(e)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize).map_err(|x| format!("D3D kezelő: {}", hr_msg(&x)))?;

            let codec = mft.cast::<ICodecAPI>().ok();
            if let Some(c) = &codec {
                let _ = c.SetValue(&CODECAPI_AVLowLatencyMode, &var_bool(true));
                let _ = c.SetValue(&CODECAPI_AVEncCommonRateControlMode, &var_u32(eAVEncCommonRateControlMode_CBR.0 as u32));
                let _ = c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &var_u32(bitrate));
                // kis VBV puffer: a kulcskockák sem okoznak nagy löketet a hálózaton
                let _ = c.SetValue(&CODECAPI_AVEncCommonBufferSize, &var_u32(bitrate / 3));
                let _ = c.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &var_u32(0));
                let _ = c.SetValue(&CODECAPI_AVEncMPVGOPSize, &var_u32(fps * 300));
            }

            let out = MFCreateMediaType().map_err(e)?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(e)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(e)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate).map_err(e)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64).map_err(e)?;
            out.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1).map_err(e)?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1).map_err(e)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(e)?;
            let mut prof_ok = false;
            for p in [eAVEncH264VProfile_High.0, eAVEncH264VProfile_Main.0, eAVEncH264VProfile_Base.0] {
                let _ = out.SetUINT32(&MF_MT_MPEG2_PROFILE, p as u32);
                if mft.SetOutputType(0, &out, 0).is_ok() {
                    prof_ok = true;
                    break;
                }
            }
            if !prof_ok {
                mft.SetOutputType(0, &out, 0).map_err(|x| format!("kimeneti típus: {}", hr_msg(&x)))?;
            }

            let inp = MFCreateMediaType().map_err(e)?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(e)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(e)?;
            inp.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64).map_err(e)?;
            inp.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1).map_err(e)?;
            inp.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1).map_err(e)?;
            inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(e)?;
            if mft.SetInputType(0, &inp, 0).is_err() {
                let mut ok = false;
                let mut i = 0;
                while let Ok(t) = mft.GetInputAvailableType(0, i) {
                    i += 1;
                    if t.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_NV12) {
                        let _ = t.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64);
                        let _ = t.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1);
                        if mft.SetInputType(0, &t, 0).is_ok() {
                            ok = true;
                            break;
                        }
                    }
                }
                if !ok {
                    return Err("bemeneti típus (NV12) elutasítva".into());
                }
            }
            if let Some(c) = &codec {
                let _ = c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &var_u32(bitrate));
            }
            let info = mft.GetOutputStreamInfo(0).map_err(e)?;
            let provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32) != 0;
            let cb = info.cbSize.max(w * h * 3 / 2);

            let gen: IMFMediaEventGenerator = mft.cast().map_err(e)?;
            mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0).map_err(e)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(e)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(e)?;

            let need = Arc::new((Mutex::new(0i32), Condvar::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let (n2, s2) = (need.clone(), stop.clone());
            let m2 = SendBox(mft.clone());
            let g2 = SendBox(gen);
            let thread = std::thread::Builder::new()
                .name("gs-mf-events".into())
                .spawn(move || {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    let (mft, gen) = (m2, g2);
                    let mut errs = 0u32;
                    loop {
                        let ev = match gen.0.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) {
                            Ok(ev) => ev,
                            Err(_) => break,
                        };
                        if s2.load(Ordering::Relaxed) {
                            break;
                        }
                        let t = ev.GetType().unwrap_or(0);
                        if t == METransformNeedInput.0 as u32 {
                            let (m, c) = &*n2;
                            *m.lock().unwrap() += 1;
                            c.notify_one();
                        } else if t == METransformHaveOutput.0 as u32 {
                            if let Err(x) = process_output(&mft.0, &sink, provides, cb) {
                                errs += 1;
                                if errs <= 20 {
                                    log::warn!("MF kimenet: {}", hr_msg(&x));
                                }
                            }
                        }
                    }
                })
                .map_err(|x| x.to_string())?;

            Ok(MfEncoder {
                mft: SendBox(mft),
                codec: codec.map(SendBox),
                _mgr: Some(SendBox(mgr)),
                need,
                stop,
                thread: Some(thread),
                name,
                fps,
            })
        }
    }

    pub fn set_bitrate(&mut self, b: u32) {
        if let Some(c) = &self.codec {
            unsafe {
                let _ = c.0.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &var_u32(b));
            }
        }
    }

    pub fn set_fps(&mut self, fps: u32) {
        self.fps = fps;
    }

    /// NV12 textúra beadása a kódolónak (ha a kódoló épp nem kér bemenetet, a képkockát eldobjuk)
    pub fn submit(&mut self, tex: &ID3D11Texture2D, ts: Duration, key: bool) -> Result<(), String> {
        {
            let (m, c) = &*self.need;
            let mut g = m.lock().unwrap();
            if *g <= 0 {
                let (g2, _) = c.wait_timeout(g, Duration::from_millis(40)).unwrap();
                g = g2;
            }
            if *g <= 0 {
                return Ok(());
            }
            *g -= 1;
        }
        let e = |x: windows::core::Error| hr_msg(&x);
        unsafe {
            if key {
                if let Some(c) = &self.codec {
                    let _ = c.0.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &var_u32(1));
                }
            }
            let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false).map_err(e)?;
            if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
                if let Ok(len) = b2.GetContiguousLength() {
                    let _ = buf.SetCurrentLength(len);
                }
            }
            let s = MFCreateSample().map_err(e)?;
            s.AddBuffer(&buf).map_err(e)?;
            s.SetSampleTime((ts.as_nanos() / 100) as i64).map_err(e)?;
            s.SetSampleDuration(10_000_000 / self.fps.max(1) as i64).map_err(e)?;
            self.mft.0.ProcessInput(0, &s, 0).map_err(e)?;
        }
        Ok(())
    }
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        unsafe {
            let _ = self.mft.0.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            if let Ok(sd) = self.mft.0.cast::<IMFShutdown>() {
                let _ = sd.Shutdown();
                if let Some(t) = self.thread.take() {
                    let _ = t.join();
                }
            }
        }
    }
}

fn process_output(mft: &IMFTransform, sink: &Sink, provides: bool, cb: u32) -> windows::core::Result<()> {
    unsafe {
        let sample = if provides {
            None
        } else {
            let s = MFCreateSample()?;
            let b = MFCreateMemoryBuffer(cb)?;
            s.AddBuffer(&b)?;
            Some(s)
        };
        let mut out = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(sample), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
        let mut status = 0u32;
        let r = mft.ProcessOutput(0, &mut out, &mut status);
        let sample = ManuallyDrop::take(&mut out[0].pSample);
        let _events = ManuallyDrop::take(&mut out[0].pEvents);
        if let Err(x) = r {
            if x.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                let t = mft.GetOutputAvailableType(0, 0)?;
                mft.SetOutputType(0, &t, 0)?;
                return Ok(());
            }
            if x.code() == MF_E_TRANSFORM_NEED_MORE_INPUT {
                return Ok(());
            }
            return Err(x);
        }
        let Some(sample) = sample else { return Ok(()) };
        let buf = sample.ConvertToContiguousBuffer()?;
        let mut p: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        buf.Lock(&mut p, None, Some(&mut len))?;
        let data = std::slice::from_raw_parts(p, len as usize).to_vec();
        let _ = buf.Unlock();
        if !sink.has_params() {
            if let Ok(t) = mft.GetOutputCurrentType(0) {
                if let Ok(n) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
                    let mut hdr = vec![0u8; n as usize];
                    if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut hdr, None).is_ok() {
                        sink.set_header(&hdr);
                    }
                }
            }
        }
        sink.deliver(data);
        Ok(())
    }
}

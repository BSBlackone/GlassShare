//! A néző hangjának lejátszása a VB-CABLE "CABLE Input" eszközre (WASAPI, megosztott mód, kis puffer)
use super::hr_msg;
use crate::mic::{idle, Shared, RATE};
use std::time::Duration;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};

fn find_cable() -> Option<(IMMDevice, String)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let col = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).ok()?;
        let n = col.GetCount().ok()?;
        let mut best: Option<(IMMDevice, String, i32)> = None;
        for i in 0..n {
            let Ok(dev) = col.Item(i) else { continue };
            let Ok(store) = dev.OpenPropertyStore(STGM_READ) else { continue };
            let Ok(pv) = store.GetValue(&PKEY_Device_FriendlyName) else { continue };
            let Ok(p) = PropVariantToStringAlloc(&pv) else { continue };
            let name = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            let low = name.to_lowercase();
            // "CABLE Input (VB-Audio Virtual Cable)" a legjobb; utána bármely VB-Audio / virtuális kábel bemenet
            let score = if low.starts_with("cable input") { 3 } else if low.contains("cable") && low.contains("input") { 2 } else if low.contains("vb-audio") { 1 } else { 0 };
            if score > 0 && best.as_ref().map(|b| score > b.2).unwrap_or(true) {
                best = Some((dev, name, score));
            }
        }
        best.map(|(d, n, _)| (d, n))
    }
}

pub fn find_cable_name() -> Option<String> {
    find_cable().map(|x| x.1)
}

pub fn run(sh: &Shared) -> Result<(), String> {
    let e = |x: windows::core::Error| hr_msg(&x);
    let (dev, name) = find_cable().ok_or("nincs VB-CABLE (CABLE Input) eszköz – telepítsd: https://vb-audio.com/Cable/")?;
    log::info!("virtuális mikrofon: {name}");
    {
        let mut st = sh.q.lock().unwrap();
        st.device = Some(name);
        st.error = None;
    }
    unsafe {
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).map_err(e)?;
        let wf = WAVEFORMATEX {
            wFormatTag: windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: 2,
            nSamplesPerSec: RATE as u32,
            nAvgBytesPerSec: RATE as u32 * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        client
            .Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, 300_000, 0, &wf, None)
            .map_err(e)?;
        let total = client.GetBufferSize().map_err(e)?;
        let render: IAudioRenderClient = client.GetService().map_err(e)?;
        client.Start().map_err(e)?;
        // célzott töltöttség: ~20 ms a hangkártya pufferében
        let target = (RATE * 20 / 1000) as u32;
        loop {
            std::thread::sleep(Duration::from_millis(3));
            let padding = client.GetCurrentPadding().map_err(e)?;
            let free = total.saturating_sub(padding);
            let want = target.saturating_sub(padding).min(free);
            let mut st = sh.q.lock().unwrap();
            if idle(&st) && st.pcm.is_empty() {
                drop(st);
                let _ = client.Stop();
                return Ok(());
            }
            let n = (st.pcm.len() as u32).min(want);
            if n == 0 {
                continue;
            }
            let p = render.GetBuffer(n).map_err(e)? as *mut f32;
            let out = std::slice::from_raw_parts_mut(p, n as usize * 2);
            for i in 0..n as usize {
                let s = st.pcm.pop_front().unwrap_or(0.0);
                out[i * 2] = s;
                out[i * 2 + 1] = s;
            }
            drop(st);
            render.ReleaseBuffer(n, 0).map_err(e)?;
        }
    }
}

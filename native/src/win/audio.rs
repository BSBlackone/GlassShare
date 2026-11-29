//! Rendszerhang: WASAPI loopback (amit a gép lejátszik), 48 kHz sztereó float → Opus
use super::hr_msg;
use crate::opus::{AudioPump, RATE};
use crate::{AudioCtl, AudioPacket};
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};

pub fn start_audio(ctl: Arc<AudioCtl>, tx: broadcast::Sender<Arc<AudioPacket>>) -> Result<(), String> {
    let (rtx, rrx) = mpsc::channel::<Result<(), String>>();
    std::thread::Builder::new()
        .name("gs-audio".into())
        .spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut pump = match AudioPump::new(ctl.clone(), tx) {
                Ok(p) => p,
                Err(e) => {
                    let _ = rtx.send(Err(e));
                    return;
                }
            };
            let mut first = true;
            while !ctl.stop.load(Ordering::Relaxed) {
                match Loopback::open() {
                    Ok(lb) => {
                        if first {
                            let _ = rtx.send(Ok(()));
                            first = false;
                        }
                        // hibánál (pl. másik hangkimenetre váltás) újranyitjuk
                        if let Err(e) = lb.run(&ctl, &mut pump) {
                            log::warn!("hangrögzítés: {e}");
                        }
                    }
                    Err(e) => {
                        if first {
                            let _ = rtx.send(Err(e));
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(500));
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    rrx.recv_timeout(Duration::from_secs(8)).map_err(|_| "a hangrögzítő nem indult el".to_string())?
}

struct Loopback {
    client: IAudioClient,
    cap: IAudioCaptureClient,
}

impl Loopback {
    fn open() -> Result<Loopback, String> {
        let e = |x: windows::core::Error| hr_msg(&x);
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(e)?;
            let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).map_err(e)?;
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
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    200_000,
                    0,
                    &wf,
                    None,
                )
                .map_err(e)?;
            let cap: IAudioCaptureClient = client.GetService().map_err(e)?;
            client.Start().map_err(e)?;
            Ok(Loopback { client, cap })
        }
    }

    fn run(&self, ctl: &AudioCtl, pump: &mut AudioPump) -> Result<(), String> {
        let e = |x: windows::core::Error| hr_msg(&x);
        let mut last_data = Instant::now();
        let mut silence: Option<(Instant, usize)> = None;
        while !ctl.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(3));
            let mut got = false;
            unsafe {
                loop {
                    let n = self.cap.GetNextPacketSize().map_err(e)?;
                    if n == 0 {
                        break;
                    }
                    let mut p: *mut u8 = std::ptr::null_mut();
                    let mut frames = 0u32;
                    let mut flags = 0u32;
                    self.cap.GetBuffer(&mut p, &mut frames, &mut flags, None, None).map_err(e)?;
                    if frames > 0 {
                        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || p.is_null() {
                            pump.push_silence(frames as usize);
                        } else {
                            let s = std::slice::from_raw_parts(p as *const f32, frames as usize * 2);
                            pump.push(s);
                        }
                        got = true;
                    }
                    self.cap.ReleaseBuffer(frames).map_err(e)?;
                }
            }
            if got {
                last_data = Instant::now();
                silence = None;
            } else if last_data.elapsed() > Duration::from_millis(40) {
                // ha semmi nem szól, a loopback nem ad adatot: csendet küldünk, hogy az időzítés folyamatos maradjon
                let (t0, sent) = silence.get_or_insert((Instant::now(), 0));
                let should = (t0.elapsed().as_secs_f64() * RATE as f64) as usize;
                if should > *sent {
                    pump.push_silence(should - *sent);
                    *sent = should;
                }
            }
        }
        unsafe {
            let _ = self.client.Stop();
        }
        Ok(())
    }
}

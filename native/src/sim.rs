//! Nem Windows rendszeren (fejlesztés / teszt): mesterséges kép (mozgó minta) és hang (szinusz)
use crate::h264::{bgra_to_i420, out_size, ParamSets, SoftEncoder};
use crate::opus::{AudioPump, FRAME, RATE};
use crate::{AudioCtl, AudioPacket, Config, EncodedFrame, MonRect, PipeCtl};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

pub fn start_video(mon: MonRect, cfg: &Config, ctl: Arc<PipeCtl>, tx: broadcast::Sender<Arc<EncodedFrame>>) -> Result<String, String> {
    let (w, h) = out_size(mon.w as u32, mon.h as u32, cfg.max_height);
    let (w, h) = (w as usize, h as usize);
    let mut enc = SoftEncoder::new(ctl.bitrate.load(Ordering::Relaxed), cfg.fps)?;
    ctl.set_size(w as u32, h as u32);
    std::thread::Builder::new().name(format!("gs-sim-{}", mon.id)).spawn(move || {
        let mut bgra = vec![0u8; w * h * 4];
        let (mut y, mut u, mut v) = (vec![], vec![], vec![]);
        let mut ps = ParamSets::default();
        let mut t = 0u32;
        let mut cur_bitrate = ctl.bitrate.load(Ordering::Relaxed);
        let mut next = Instant::now();
        while !ctl.stop.load(Ordering::Relaxed) {
            let fps = ctl.fps.load(Ordering::Relaxed).max(1);
            next += Duration::from_secs_f64(1.0 / fps as f64);
            let now = Instant::now();
            if next > now { std::thread::sleep(next - now); } else { next = now; }
            if ctl.subs.load(Ordering::Relaxed) == 0 { continue; }
            t += 1;
            // mozgó sáv + monitor-azonosító szín
            for row in 0..h {
                for x in 0..w {
                    let p = (row * w + x) * 4;
                    let band = ((x as u32 + t * 8) / 64) % 2 == 0;
                    bgra[p] = if band { 200 } else { 40 };
                    bgra[p + 1] = ((row * 255) / h) as u8;
                    bgra[p + 2] = (mon.id * 120) as u8;
                    bgra[p + 3] = 255;
                }
            }
            ctl.cap_frames.fetch_add(1, Ordering::Relaxed);
            let b = ctl.bitrate.load(Ordering::Relaxed);
            if b != cur_bitrate { enc.set_bitrate(b); cur_bitrate = b; }
            bgra_to_i420(&bgra, w * 4, w, h, &mut y, &mut u, &mut v);
            let key = ctl.force_key.swap(false, Ordering::Relaxed);
            match enc.encode(&y, &u, &v, w, h, key) {
                Ok(data) if !data.is_empty() => {
                    let (data, key) = ps.process(data);
                    ctl.enc_frames.fetch_add(1, Ordering::Relaxed);
                    let _ = tx.send(Arc::new(EncodedFrame { data: data.into(), key }));
                }
                Ok(_) => {}
                Err(e) => log::warn!("{e}"),
            }
        }
    }).map_err(|e| e.to_string())?;
    Ok("OpenH264 (szoftveres)".into())
}

pub fn start_audio(ctl: Arc<AudioCtl>, tx: broadcast::Sender<Arc<AudioPacket>>) -> Result<(), String> {
    let mut pump = AudioPump::new(ctl.clone(), tx)?;
    std::thread::Builder::new().name("gs-sim-audio".into()).spawn(move || {
        let mut ph = 0f32;
        let start = Instant::now();
        let mut produced = 0usize;
        while !ctl.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
            let want = (start.elapsed().as_secs_f64() * RATE as f64) as usize;
            let n = want.saturating_sub(produced);
            if n < FRAME { continue; }
            let mut pcm = Vec::with_capacity(n * 2);
            for _ in 0..n {
                let s = (ph * std::f32::consts::TAU).sin() * 0.2;
                ph = (ph + 440.0 / RATE as f32) % 1.0;
                pcm.push(s);
                pcm.push(s);
            }
            produced += n;
            pump.push(&pcm);
        }
    }).map_err(|e| e.to_string())?;
    Ok(())
}

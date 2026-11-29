//! GlassShare natív motor: képernyőrögzítés (DXGI), hardveres H.264 kódolás (Media Foundation),
//! rendszerhang (WASAPI + Opus) és saját WebRTC küldő (webrtc-rs).
//! A néző oldal változatlan: a böngésző/WebView beépített WebRTC-je fogadja a folyamot.

pub mod h264;
pub mod mic;
mod opus;
mod rtc;
#[cfg(not(windows))]
mod sim;
#[cfg(windows)]
mod win;

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::broadcast;

pub use rtc::IceServer;
pub use webrtc::ice_transport::ice_candidate::RTCIceCandidateInit;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// 0 = natív felbontás, különben a maximális képmagasság
    #[serde(default)]
    pub max_height: u32,
    #[serde(default = "yes")]
    pub audio: bool,
    #[serde(default = "default_audio_kbps")]
    pub audio_kbps: u32,
}
fn yes() -> bool {
    true
}
fn default_audio_kbps() -> u32 {
    256
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
pub struct MonRect {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    #[serde(default)]
    pub primary: bool,
}

/// egy kódolt képkocka (Annex-B H.264)
pub struct EncodedFrame {
    pub data: Bytes,
    pub key: bool,
}

/// egy kódolt hangcsomag (Opus)
pub struct AudioPacket {
    pub data: Bytes,
    pub dur: Duration,
}

/// a rögzítő/kódoló szál és a motor közötti vezérlés
pub struct PipeCtl {
    pub subs: AtomicUsize,
    pub force_key: AtomicBool,
    pub bitrate: AtomicU32,
    pub stop: AtomicBool,
    pub cap_frames: AtomicU64,
    pub enc_frames: AtomicU64,
    pub size: AtomicU64,
    pub fps: AtomicU32,
    pub max_height: AtomicU32,
}
impl PipeCtl {
    fn new(cfg: &Config) -> Self {
        PipeCtl {
            subs: AtomicUsize::new(0),
            force_key: AtomicBool::new(true),
            bitrate: AtomicU32::new(start_bitrate(cfg)),
            stop: AtomicBool::new(false),
            cap_frames: AtomicU64::new(0),
            enc_frames: AtomicU64::new(0),
            size: AtomicU64::new(0),
            fps: AtomicU32::new(cfg.fps.clamp(5, 240)),
            max_height: AtomicU32::new(cfg.max_height),
        }
    }
    pub fn set_size(&self, w: u32, h: u32) {
        self.size.store(((w as u64) << 32) | h as u64, Ordering::Relaxed);
    }
    pub fn get_size(&self) -> (u32, u32) {
        let v = self.size.load(Ordering::Relaxed);
        ((v >> 32) as u32, v as u32)
    }
}

fn start_bitrate(cfg: &Config) -> u32 {
    (cfg.bitrate_kbps.max(500) * 1000).min(12_000_000)
}

pub struct AudioCtl {
    pub stop: AtomicBool,
    pub subs: AtomicUsize,
    pub bitrate: AtomicU32,
}

pub(crate) struct VideoPipe {
    pub mon: MonRect,
    pub tx: broadcast::Sender<Arc<EncodedFrame>>,
    pub ctl: Arc<PipeCtl>,
    pub encoder: String,
}

pub(crate) struct AudioBus {
    pub tx: broadcast::Sender<Arc<AudioPacket>>,
    pub ctl: Arc<AudioCtl>,
}

/// események a felület felé (Tauri emit, teszt esetén kiírás)
pub trait Emit: Send + Sync + 'static {
    fn emit(&self, event: &str, payload: Value);
}

pub(crate) struct Shared {
    pub pipes: Mutex<HashMap<u32, Arc<VideoPipe>>>,
    pub audio: Mutex<Option<Arc<AudioBus>>>,
    pub cfg: Mutex<Option<Config>>,
    pub emit: Arc<dyn Emit>,
}

impl Shared {
    pub fn pipe(&self, id: u32) -> Option<Arc<VideoPipe>> {
        let p = self.pipes.lock().unwrap();
        p.get(&id).cloned().or_else(|| p.values().find(|x| x.mon.primary).cloned()).or_else(|| p.values().next().cloned())
    }
    pub fn max_bitrate(&self) -> u32 {
        self.cfg.lock().unwrap().as_ref().map(|c| c.bitrate_kbps.max(500) * 1000).unwrap_or(20_000_000)
    }
}

struct StatPrev {
    at: Instant,
    bytes: u64,
    frames: u64,
    cap: u64,
}

pub struct Engine {
    rt: Handle,
    shared: Arc<Shared>,
    peers: tokio::sync::Mutex<HashMap<String, Arc<rtc::Peer>>>,
    prev: Mutex<HashMap<String, StatPrev>>,
}

impl Engine {
    pub fn new(rt: Handle, emit: Arc<dyn Emit>) -> Self {
        Engine {
            rt,
            shared: Arc::new(Shared { pipes: Mutex::new(HashMap::new()), audio: Mutex::new(None), cfg: Mutex::new(None), emit }),
            peers: tokio::sync::Mutex::new(HashMap::new()),
            prev: Mutex::new(HashMap::new()),
        }
    }

    pub fn running(&self) -> bool {
        !self.shared.pipes.lock().unwrap().is_empty()
    }

    /// rögzítés + kódolás indítása minden megadott monitorra (a fő monitornak sikerülnie kell)
    pub fn start(&self, cfg: Config, mons: Vec<MonRect>) -> Result<Value, String> {
        if self.running() {
            self.stop_pipes();
        }
        if mons.is_empty() {
            return Err("Nincs monitor".into());
        }
        *self.shared.cfg.lock().unwrap() = Some(cfg.clone());
        let mut order = mons.clone();
        order.sort_by_key(|m| !m.primary);
        let mut encoders = vec![];
        let mut ok_mons = vec![];
        let mut first_err = None;
        for (i, m) in order.iter().enumerate() {
            let ctl = Arc::new(PipeCtl::new(&cfg));
            let (tx, _) = broadcast::channel(8);
            #[cfg(windows)]
            let r = win::start_video(*m, &cfg, ctl.clone(), tx.clone());
            #[cfg(not(windows))]
            let r = sim::start_video(*m, &cfg, ctl.clone(), tx.clone());
            match r {
                Ok(name) => {
                    encoders.push(name.clone());
                    ok_mons.push(m.id);
                    self.shared.pipes.lock().unwrap().insert(m.id, Arc::new(VideoPipe { mon: *m, tx, ctl, encoder: name }));
                }
                Err(e) => {
                    log::warn!("monitor {} rögzítése sikertelen: {e}", m.id);
                    if i == 0 {
                        first_err = Some(e);
                        break;
                    }
                }
            }
        }
        if let Some(e) = first_err {
            self.stop_pipes();
            return Err(e);
        }
        let mut audio_ok = false;
        if cfg.audio {
            let ctl = Arc::new(AudioCtl { stop: AtomicBool::new(false), subs: AtomicUsize::new(0), bitrate: AtomicU32::new(cfg.audio_kbps.clamp(32, 510) * 1000) });
            let (tx, _) = broadcast::channel(64);
            #[cfg(windows)]
            let r = win::start_audio(ctl.clone(), tx.clone());
            #[cfg(not(windows))]
            let r = sim::start_audio(ctl.clone(), tx.clone());
            match r {
                Ok(()) => {
                    audio_ok = true;
                    *self.shared.audio.lock().unwrap() = Some(Arc::new(AudioBus { tx, ctl }));
                }
                Err(e) => log::warn!("hang rögzítése sikertelen: {e}"),
            }
        }
        Ok(json!({ "encoder": encoders.first().cloned().unwrap_or_default(), "encoders": encoders, "monitors": ok_mons, "audio": audio_ok }))
    }

    fn stop_pipes(&self) {
        for (_, p) in self.shared.pipes.lock().unwrap().drain() {
            p.ctl.stop.store(true, Ordering::SeqCst);
        }
        if let Some(a) = self.shared.audio.lock().unwrap().take() {
            a.ctl.stop.store(true, Ordering::SeqCst);
        }
    }

    pub async fn stop(&self) {
        let peers: Vec<_> = self.peers.lock().await.drain().map(|(_, p)| p).collect();
        for p in peers {
            p.close().await;
        }
        self.stop_pipes();
    }

    /// néző létrehozása (ha még nincs) és ajánlat (SDP offer) készítése
    pub async fn offer(&self, viewer: String, ice: Vec<IceServer>, mon: u32, ice_restart: bool) -> Result<String, String> {
        let existing = self.peers.lock().await.get(&viewer).cloned();
        let peer = match existing {
            Some(p) => p,
            None => {
                let p = rtc::Peer::create(viewer.clone(), ice, mon, self.shared.clone(), self.rt.clone()).await.map_err(|e| e.to_string())?;
                self.peers.lock().await.insert(viewer.clone(), p.clone());
                p
            }
        };
        peer.offer(ice_restart).await.map_err(|e| e.to_string())
    }

    pub async fn answer(&self, viewer: &str, sdp: String) -> Result<(), String> {
        let p = self.peer(viewer).await?;
        p.answer(sdp).await.map_err(|e| e.to_string())
    }

    pub async fn candidate(&self, viewer: &str, c: RTCIceCandidateInit) -> Result<(), String> {
        let p = self.peer(viewer).await?;
        p.candidate(c).await.map_err(|e| e.to_string())
    }

    pub async fn close(&self, viewer: &str) {
        let p = self.peers.lock().await.remove(viewer);
        self.prev.lock().unwrap().remove(viewer);
        if let Some(p) = p {
            p.close().await;
        }
    }

    pub async fn send(&self, viewer: &str, label: &str, data: String) -> Result<(), String> {
        let p = self.peer(viewer).await?;
        p.send(label, data).await.map_err(|e| e.to_string())
    }

    pub async fn set_source(&self, viewer: &str, mon: u32) -> Result<(), String> {
        let p = self.peer(viewer).await?;
        p.set_source(mon);
        Ok(())
    }

    /// bitráta / FPS módosítása futás közben
    pub fn set_config(&self, bitrate_kbps: u32, fps: u32) {
        if let Some(c) = self.shared.cfg.lock().unwrap().as_mut() {
            c.bitrate_kbps = bitrate_kbps;
            c.fps = fps;
        }
        for p in self.shared.pipes.lock().unwrap().values() {
            p.ctl.fps.store(fps.clamp(5, 240), Ordering::Relaxed);
            let b = p.ctl.bitrate.load(Ordering::Relaxed).min(bitrate_kbps.max(500) * 1000);
            p.ctl.bitrate.store(b, Ordering::Relaxed);
        }
    }

    pub async fn stats(&self, viewer: &str) -> Result<Value, String> {
        let p = self.peer(viewer).await?;
        let pipe = self.shared.pipe(p.mon());
        let st = &p.st;
        let bytes = st.bytes.load(Ordering::Relaxed);
        let frames = st.frames.load(Ordering::Relaxed);
        let cap = pipe.as_ref().map(|x| x.ctl.cap_frames.load(Ordering::Relaxed)).unwrap_or(0);
        let route = p.route().await;
        let now = Instant::now();
        let mut prev = self.prev.lock().unwrap();
        let (bitrate, fps, cap_fps) = match prev.get(viewer) {
            Some(pr) => {
                let dt = now.duration_since(pr.at).as_secs_f64().max(0.001);
                (
                    (bytes.saturating_sub(pr.bytes)) as f64 * 8.0 / dt,
                    (frames.saturating_sub(pr.frames)) as f64 / dt,
                    (cap.saturating_sub(pr.cap)) as f64 / dt,
                )
            }
            None => (0.0, 0.0, 0.0),
        };
        prev.insert(viewer.to_string(), StatPrev { at: now, bytes, frames, cap });
        let (w, h) = pipe.as_ref().map(|x| x.ctl.get_size()).unwrap_or((0, 0));
        let target = st.target.load(Ordering::Relaxed);
        let max = self.shared.max_bitrate();
        drop(prev);
        Ok(json!({
            "bitrate": bitrate, "fps": fps, "capFps": cap_fps.round(),
            "res": if w > 0 { format!("{w}×{h}") } else { "—".into() },
            "encoder": pipe.as_ref().map(|x| x.encoder.clone()).unwrap_or_default(),
            "rtt": st.rtt.load(Ordering::Relaxed).checked_sub(0).filter(|v| *v != u32::MAX),
            "loss": st.loss.load(Ordering::Relaxed) as f64 / 10.0,
            "target": target,
            "limit": if target + 200_000 < max { "bandwidth" } else { "none" },
            "route": route,
        }))
    }

    async fn peer(&self, viewer: &str) -> Result<Arc<rtc::Peer>, String> {
        self.peers.lock().await.get(viewer).cloned().ok_or_else(|| "Ismeretlen néző".to_string())
    }
}

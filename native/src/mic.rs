//! A néző mikrofonja a fő gépen: adatcsatornán érkező Opus (vagy nyers PCM) csomagok dekódolása,
//! kis puffer, lejátszás a VB-CABLE virtuális kábel bemenetére ("CABLE Input") – így a gépen futó
//! programok a "CABLE Output" mikrofonon élőben hallják a nézőt.
//!
//! Csomag: [típus u8: 1 = Opus 48 kHz mono, 2 = PCM s16le 48 kHz mono][sorszám u16 LE][adat]

use audiopus_sys as ffi;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const RATE: usize = 48000;
/// ennél több várakozó hang esetén a legrégebbit eldobjuk (késleltetés-korlát)
const MAX_QUEUE: usize = RATE * 80 / 1000;
const TRIM_TO: usize = RATE * 30 / 1000;

pub struct Shared {
    pub q: Mutex<State>,
    pub cv: Condvar,
}
pub struct State {
    pub pcm: VecDeque<f32>, // mono
    pub last: Option<Instant>,
    pub running: bool,
    pub device: Option<String>,
    pub error: Option<String>,
    pub packets: u64,
    dec: Option<Decoder>,
    last_seq: Option<u16>,
}

struct Decoder(*mut ffi::OpusDecoder);
unsafe impl Send for Decoder {}
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { ffi::opus_decoder_destroy(self.0) };
    }
}
impl Decoder {
    fn new() -> Option<Self> {
        let mut err = 0;
        let d = unsafe { ffi::opus_decoder_create(RATE as i32, 1, &mut err) };
        if d.is_null() || err != 0 {
            None
        } else {
            Some(Decoder(d))
        }
    }
    fn decode(&mut self, data: Option<&[u8]>, out: &mut Vec<f32>) {
        let mut buf = vec![0f32; RATE / 10]; // max 100 ms
        let n = unsafe {
            match data {
                Some(d) => ffi::opus_decode_float(self.0, d.as_ptr(), d.len() as i32, buf.as_mut_ptr(), buf.len() as i32, 0),
                // csomagvesztés-pótlás (10 ms)
                None => ffi::opus_decode_float(self.0, std::ptr::null(), 0, buf.as_mut_ptr(), (RATE / 100) as i32, 0),
            }
        };
        if n > 0 {
            out.extend_from_slice(&buf[..n as usize]);
        }
    }
}

pub static MIC: LazyLock<Arc<Shared>> = LazyLock::new(|| {
    Arc::new(Shared {
        q: Mutex::new(State { pcm: VecDeque::new(), last: None, running: false, device: None, error: None, packets: 0, dec: None, last_seq: None }),
        cv: Condvar::new(),
    })
});

/// egy csomag a nézőtől
pub fn push(pkt: &[u8]) {
    if pkt.len() < 3 {
        return;
    }
    let (kind, seq, data) = (pkt[0], u16::from_le_bytes([pkt[1], pkt[2]]), &pkt[3..]);
    let mut out = Vec::with_capacity(960);
    let start;
    {
        let mut st = MIC.q.lock().unwrap();
        st.packets += 1;
        // elveszett csomagok pótlása (max. 3)
        if let Some(prev) = st.last_seq {
            let gap = seq.wrapping_sub(prev);
            if gap == 0 || gap > 30000 {
                return; // ismétlés / régi csomag
            }
            if kind == 1 && gap > 1 && gap <= 4 {
                if let Some(d) = st.dec.as_mut() {
                    for _ in 1..gap {
                        d.decode(None, &mut out);
                    }
                }
            }
        }
        st.last_seq = Some(seq);
        match kind {
            1 => {
                if st.dec.is_none() {
                    st.dec = Decoder::new();
                }
                if let Some(d) = st.dec.as_mut() {
                    d.decode(Some(data), &mut out);
                }
            }
            2 => {
                for c in data.chunks_exact(2) {
                    out.push(i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0);
                }
            }
            _ => return,
        }
        st.pcm.extend(out);
        if st.pcm.len() > MAX_QUEUE {
            let drop = st.pcm.len() - TRIM_TO;
            st.pcm.drain(..drop);
        }
        st.last = Some(Instant::now());
        start = !st.running;
        if start {
            st.running = true;
        }
    }
    MIC.cv.notify_one();
    if start {
        start_player();
    }
}

fn start_player() {
    let _ = std::thread::Builder::new().name("gs-mic".into()).spawn(|| {
        #[cfg(windows)]
        let r = crate::win::micout::run(&MIC);
        #[cfg(not(windows))]
        let r = sim_run(&MIC);
        let mut st = MIC.q.lock().unwrap();
        st.running = false;
        st.dec = None;
        st.last_seq = None;
        st.pcm.clear();
        if let Err(e) = r {
            log::warn!("virtuális mikrofon: {e}");
            st.error = Some(e);
        }
    });
}

/// a lejátszó kilép, ha ennyi ideig nem jön hang (a néző kikapcsolta a mikrofont)
pub fn idle(st: &State) -> bool {
    st.last.map(|t| t.elapsed() > Duration::from_secs(3)).unwrap_or(true)
}

#[cfg(not(windows))]
fn sim_run(sh: &Shared) -> Result<(), String> {
    // teszt: a hangot "lejátsszuk" valós időben (eldobjuk)
    {
        sh.q.lock().unwrap().device = Some("Teszt kimenet".into());
    }
    loop {
        std::thread::sleep(Duration::from_millis(10));
        let mut st = sh.q.lock().unwrap();
        let n = st.pcm.len().min(RATE / 100);
        st.pcm.drain(..n);
        if idle(&st) {
            return Ok(());
        }
    }
}

/// állapot a felületnek: van-e virtuális kábel, fut-e, hány csomag jött
pub fn status() -> serde_json::Value {
    #[cfg(windows)]
    let dev = crate::win::micout::find_cable_name();
    #[cfg(not(windows))]
    let dev: Option<String> = Some("Teszt kimenet".into());
    let st = MIC.q.lock().unwrap();
    serde_json::json!({ "device": dev, "running": st.running, "packets": st.packets, "error": st.error })
}

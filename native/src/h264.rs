//! H.264 segédek: NAL egységek, SPS/PPS gyorsítótár, szoftveres (OpenH264) tartalék kódoló,
//! színtér-konverziók (BT.601, korlátozott tartomány – ugyanaz, amit a Chrome is használ).

use openh264::encoder::{BitRate, Complexity, Encoder, EncoderConfig, FrameRate, RateControlMode, SpsPpsStrategy, UsageType};
use openh264::formats::YUVSlices;
use openh264::OpenH264API;

/// NAL egységek (típus, tartalom kezdőkóddal együtt) egy Annex-B folyamban
pub fn nal_units(data: &[u8]) -> Vec<(u8, std::ops::Range<usize>)> {
    let mut starts = vec![];
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let s = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            starts.push((s, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = vec![];
    for (k, &(s, p)) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map(|x| x.0).unwrap_or(data.len());
        if p < end {
            out.push((data[p] & 0x1f, s..end));
        }
    }
    out
}

/// figyeli az SPS/PPS egységeket, és ha egy kulcskockából hiányoznak, elé teszi őket
#[derive(Default)]
pub struct ParamSets {
    sps: Vec<u8>,
    pps: Vec<u8>,
}
impl ParamSets {
    pub fn set_from_header(&mut self, hdr: &[u8]) {
        for (t, r) in nal_units(hdr) {
            if t == 7 {
                self.sps = hdr[r].to_vec();
            } else if t == 8 {
                self.pps = hdr[r].to_vec();
            }
        }
    }
    pub fn has(&self) -> bool {
        !self.sps.is_empty() && !self.pps.is_empty()
    }
    /// visszaadja a (javított) képkockát és hogy kulcskocka-e
    pub fn process(&mut self, data: Vec<u8>) -> (Vec<u8>, bool) {
        let nals = nal_units(&data);
        let mut key = false;
        let mut has_sps = false;
        for (t, r) in &nals {
            match t {
                5 => key = true,
                7 => {
                    has_sps = true;
                    self.sps = data[r.clone()].to_vec();
                }
                8 => self.pps = data[r.clone()].to_vec(),
                _ => {}
            }
        }
        if key && !has_sps && self.has() {
            let mut v = Vec::with_capacity(self.sps.len() + self.pps.len() + data.len());
            v.extend_from_slice(&self.sps);
            v.extend_from_slice(&self.pps);
            v.extend_from_slice(&data);
            return (v, true);
        }
        (data, key)
    }
}

/// szoftveres H.264 kódoló (ha nincs használható hardveres)
pub struct SoftEncoder {
    enc: Encoder,
    bitrate: u32,
    fps: u32,
}
impl SoftEncoder {
    pub fn new(bitrate: u32, fps: u32) -> Result<Self, String> {
        let enc = Self::make(bitrate, fps)?;
        Ok(SoftEncoder { enc, bitrate, fps })
    }
    fn make(bitrate: u32, fps: u32) -> Result<Encoder, String> {
        let threads = std::thread::available_parallelism().map(|n| n.get().min(8) as u16).unwrap_or(4);
        let cfg = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .sps_pps_strategy(SpsPpsStrategy::ConstantId)
            .complexity(Complexity::Low)
            .skip_frames(false)
            .num_threads(threads);
        Encoder::with_api_config(OpenH264API::from_source(), cfg).map_err(|e| format!("OpenH264: {e}"))
    }
    pub fn set_bitrate(&mut self, bitrate: u32) {
        // nagy változásnál újra létrehozzuk (az OpenH264 futás közbeni bitráta-állítása nem mindig hat)
        let r = bitrate as f64 / self.bitrate as f64;
        if !(0.8..=1.25).contains(&r) {
            if let Ok(e) = Self::make(bitrate, self.fps) {
                self.enc = e;
                self.bitrate = bitrate;
            }
        }
    }
    /// I420 bemenet
    pub fn encode(&mut self, y: &[u8], u: &[u8], v: &[u8], w: usize, h: usize, key: bool) -> Result<Vec<u8>, String> {
        if key {
            self.enc.force_intra_frame();
        }
        let src = YUVSlices::new((y, u, v), (w, h), (w, w / 2, w / 2));
        let bs = self.enc.encode(&src).map_err(|e| format!("OpenH264: {e}"))?;
        Ok(bs.to_vec())
    }
}

/// BGRA → I420 (BT.601, korlátozott tartomány), páros méretekre
pub fn bgra_to_i420(src: &[u8], stride: usize, w: usize, h: usize, y: &mut Vec<u8>, u: &mut Vec<u8>, v: &mut Vec<u8>) {
    let (w, h) = (w & !1, h & !1);
    y.resize(w * h, 0);
    u.resize(w * h / 4, 0);
    v.resize(w * h / 4, 0);
    for row in 0..h {
        let line = &src[row * stride..row * stride + w * 4];
        let yl = &mut y[row * w..row * w + w];
        for x in 0..w {
            let (b, g, r) = (line[x * 4] as i32, line[x * 4 + 1] as i32, line[x * 4 + 2] as i32);
            yl[x] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
        }
    }
    for row in 0..h / 2 {
        let l0 = &src[row * 2 * stride..];
        let l1 = &src[(row * 2 + 1) * stride..];
        for x in 0..w / 2 {
            let mut b = 0;
            let mut g = 0;
            let mut r = 0;
            for l in [l0, l1] {
                for k in 0..2 {
                    let p = (x * 2 + k) * 4;
                    b += l[p] as i32;
                    g += l[p + 1] as i32;
                    r += l[p + 2] as i32;
                }
            }
            let (b, g, r) = (b / 4, g / 4, r / 4);
            u[row * w / 2 + x] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
            v[row * w / 2 + x] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
        }
    }
}

/// NV12 → I420
pub fn nv12_to_i420(src: &[u8], pitch: usize, rows: usize, w: usize, h: usize, y: &mut Vec<u8>, u: &mut Vec<u8>, v: &mut Vec<u8>) {
    y.resize(w * h, 0);
    u.resize(w * h / 4, 0);
    v.resize(w * h / 4, 0);
    for r in 0..h {
        y[r * w..r * w + w].copy_from_slice(&src[r * pitch..r * pitch + w]);
    }
    let uv = &src[pitch * rows..];
    for r in 0..h / 2 {
        let line = &uv[r * pitch..r * pitch + w];
        for x in 0..w / 2 {
            u[r * w / 2 + x] = line[x * 2];
            v[r * w / 2 + x] = line[x * 2 + 1];
        }
    }
}

/// kimeneti méret: arány megtartásával, páros számokra kerekítve
pub fn out_size(w: u32, h: u32, max_h: u32) -> (u32, u32) {
    let (mut ow, mut oh) = (w, h);
    if max_h > 0 && h > max_h {
        oh = max_h;
        ow = ((w as u64 * max_h as u64) / h as u64) as u32;
    }
    (ow & !1, oh & !1)
}

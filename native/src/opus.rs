//! Opus kódoló (48 kHz sztereó, 10 ms-os keretek, alacsony késleltetésű mód)
use audiopus_sys as ffi;

pub struct OpusEncoder {
    st: *mut ffi::OpusEncoder,
    bitrate: i32,
}
unsafe impl Send for OpusEncoder {}

pub const RATE: usize = 48000;
pub const FRAME: usize = 480; // 10 ms

impl OpusEncoder {
    pub fn new(bitrate: u32) -> Result<Self, String> {
        let mut err = 0;
        let st = unsafe { ffi::opus_encoder_create(RATE as i32, 2, ffi::OPUS_APPLICATION_RESTRICTED_LOWDELAY, &mut err) };
        if st.is_null() || err != 0 {
            return Err(format!("Opus hiba {err}"));
        }
        let mut e = OpusEncoder { st, bitrate: 0 };
        unsafe {
            ffi::opus_encoder_ctl(st, 4010, 10i32); // OPUS_SET_COMPLEXITY
            ffi::opus_encoder_ctl(st, 4006, 1i32); // OPUS_SET_VBR
        }
        e.set_bitrate(bitrate);
        Ok(e)
    }
    pub fn set_bitrate(&mut self, bitrate: u32) {
        let b = bitrate.clamp(32_000, 510_000) as i32;
        if b != self.bitrate {
            unsafe { ffi::opus_encoder_ctl(self.st, 4002, b) }; // OPUS_SET_BITRATE
            self.bitrate = b;
        }
    }
    /// FRAME*2 db (váltott bal/jobb) float minta → Opus csomag
    pub fn encode(&mut self, pcm: &[f32]) -> Result<Vec<u8>, String> {
        let mut out = vec![0u8; 1500];
        let n = unsafe { ffi::opus_encode_float(self.st, pcm.as_ptr(), FRAME as i32, out.as_mut_ptr(), out.len() as i32) };
        if n < 0 {
            return Err(format!("Opus kódolás hiba {n}"));
        }
        out.truncate(n as usize);
        Ok(out)
    }
}
impl Drop for OpusEncoder {
    fn drop(&mut self) {
        unsafe { ffi::opus_encoder_destroy(self.st) };
    }
}

use crate::{AudioCtl, AudioPacket};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::broadcast;

/// PCM gyűjtő: 10 ms-os keretekre bont, kódol és továbbít
pub struct AudioPump {
    enc: OpusEncoder,
    buf: Vec<f32>,
    tx: broadcast::Sender<Arc<AudioPacket>>,
    ctl: Arc<AudioCtl>,
}
impl AudioPump {
    pub fn new(ctl: Arc<AudioCtl>, tx: broadcast::Sender<Arc<AudioPacket>>) -> Result<Self, String> {
        let enc = OpusEncoder::new(ctl.bitrate.load(Ordering::Relaxed))?;
        Ok(AudioPump { enc, buf: Vec::with_capacity(FRAME * 8), tx, ctl })
    }
    /// váltott (bal, jobb) float minták
    pub fn push(&mut self, pcm: &[f32]) {
        self.buf.extend_from_slice(pcm);
        while self.buf.len() >= FRAME * 2 {
            if self.tx.receiver_count() > 0 {
                self.enc.set_bitrate(self.ctl.bitrate.load(Ordering::Relaxed));
                if let Ok(pkt) = self.enc.encode(&self.buf[..FRAME * 2]) {
                    let _ = self.tx.send(Arc::new(AudioPacket { data: pkt.into(), dur: std::time::Duration::from_millis(10) }));
                }
            }
            self.buf.drain(..FRAME * 2);
        }
    }
    pub fn push_silence(&mut self, frames: usize) {
        let z = vec![0f32; frames * 2];
        self.push(&z);
    }
}

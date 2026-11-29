//! Windows: DXGI képernyőrögzítés, Media Foundation hardveres kódolás, WASAPI rendszerhang
mod audio;
mod capture;
mod mfenc;
pub(crate) mod micout;

pub use audio::start_audio;
pub use capture::start_video;

use crate::h264::ParamSets;
use crate::{EncodedFrame, PipeCtl};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// COM objektumok szálak közötti átadásához (a Media Foundation aszinkron MFT-k szálbiztosak)
pub(crate) struct SendBox<T>(pub T);
unsafe impl<T> Send for SendBox<T> {}
unsafe impl<T> Sync for SendBox<T> {}

/// a kódolt képkockák kimenete (a hardveres kódoló saját száláról is hívható)
pub(crate) struct Sink {
    pub tx: broadcast::Sender<Arc<EncodedFrame>>,
    pub ctl: Arc<PipeCtl>,
    pub ps: Mutex<ParamSets>,
}
impl Sink {
    pub fn has_params(&self) -> bool {
        self.ps.lock().unwrap().has()
    }
    pub fn set_header(&self, hdr: &[u8]) {
        self.ps.lock().unwrap().set_from_header(hdr);
    }
    pub fn deliver(&self, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        let (data, key) = self.ps.lock().unwrap().process(data);
        self.ctl.enc_frames.fetch_add(1, Ordering::Relaxed);
        let _ = self.tx.send(Arc::new(EncodedFrame { data: data.into(), key }));
    }
}

pub(crate) fn hr_msg(e: &windows::core::Error) -> String {
    format!("0x{:08X} {}", e.code().0 as u32, e.message())
}

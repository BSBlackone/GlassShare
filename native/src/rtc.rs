//! Natív WebRTC küldő (webrtc-rs): néző-kapcsolatok, kép/hang sávok, adatcsatornák,
//! kulcskocka-kérések (PLI/FIR) és veszteség/RTT alapú bitráta-szabályzás.

use crate::{Shared, VideoPipe};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::runtime::Handle;
use tokio::sync::{broadcast, watch};
use webrtc::api::interceptor_registry::{configure_nack, configure_rtcp_reports};
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264, MIME_TYPE_OPUS};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::APIBuilder;
use webrtc::data_channel::data_channel_init::RTCDataChannelInit;
use webrtc::data_channel::RTCDataChannel;
use webrtc::ice_transport::ice_candidate::{RTCIceCandidate, RTCIceCandidateInit};
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::media::Sample;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::offer_answer_options::RTCOfferOptions;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::policy::bundle_policy::RTCBundlePolicy;
use webrtc::peer_connection::policy::rtcp_mux_policy::RTCRtcpMuxPolicy;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtcp::payload_feedbacks::full_intra_request::FullIntraRequest;
use webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use webrtc::rtcp::receiver_report::ReceiverReport;
use webrtc::rtp_transceiver::rtp_codec::{RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType};
use webrtc::rtp_transceiver::rtp_sender::RTCRtpSender;
use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection;
use webrtc::rtp_transceiver::{RTCPFeedback, RTCRtpTransceiverInit};
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;
use webrtc::track::track_local::TrackLocal;

/// ICE szerver a felülettől (a böngészős formátumban: urls lehet szöveg vagy lista)
#[derive(Deserialize, Clone, Debug)]
pub struct IceServer {
    pub urls: Urls,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub credential: Option<String>,
}
#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum Urls {
    One(String),
    Many(Vec<String>),
}

pub struct PeerStats {
    pub bytes: AtomicU64,
    pub frames: AtomicU64,
    pub rtt: AtomicU32,
    pub loss: AtomicU32,
    pub target: AtomicU32,
}

pub struct Peer {
    pub id: String,
    pc: Arc<RTCPeerConnection>,
    mon_tx: watch::Sender<u32>,
    dcs: Mutex<HashMap<String, Arc<RTCDataChannel>>>,
    pub st: Arc<PeerStats>,
    shared: Arc<Shared>,
}

fn h264_cap(profile: &str) -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_H264.to_owned(),
        clock_rate: 90000,
        channels: 0,
        sdp_fmtp_line: format!("level-asymmetry-allowed=1;packetization-mode=1;profile-level-id={profile}"),
        rtcp_feedback: vec![
            RTCPFeedback { typ: "ccm".into(), parameter: "fir".into() },
            RTCPFeedback { typ: "nack".into(), parameter: "".into() },
            RTCPFeedback { typ: "nack".into(), parameter: "pli".into() },
        ],
    }
}
fn opus_cap() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_OPUS.to_owned(),
        clock_rate: 48000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1;stereo=1;sprop-stereo=1;maxplaybackrate=48000".into(),
        rtcp_feedback: vec![],
    }
}

fn ntp_mid_now() -> u32 {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() + 2_208_988_800;
    let frac = ((d.subsec_nanos() as u64) << 32) / 1_000_000_000;
    let ntp = (secs << 32) | frac;
    (ntp >> 16) as u32
}

impl Peer {
    pub async fn create(id: String, ice: Vec<IceServer>, mon: u32, shared: Arc<Shared>, rt: Handle) -> webrtc::error::Result<Arc<Peer>> {
        let mut m = MediaEngine::default();
        m.register_codec(RTCRtpCodecParameters { capability: h264_cap("640c1f"), payload_type: 102, ..Default::default() }, RTPCodecType::Video)?;
        m.register_codec(RTCRtpCodecParameters { capability: h264_cap("42e01f"), payload_type: 106, ..Default::default() }, RTPCodecType::Video)?;
        m.register_codec(RTCRtpCodecParameters { capability: opus_cap(), payload_type: 111, ..Default::default() }, RTPCodecType::Audio)?;
        let mut reg = Registry::new();
        reg = configure_nack(reg, &mut m);
        reg = configure_rtcp_reports(reg);
        // az mDNS (.local) jelölteket nem használjuk: a néző ellenőrző csomagjaiból úgyis megismerjük a címét (prflx)
        let mut se = SettingEngine::default();
        se.set_ice_multicast_dns_mode(webrtc::ice::mdns::MulticastDnsMode::Disabled);
        let api = APIBuilder::new().with_media_engine(m).with_interceptor_registry(reg).with_setting_engine(se).build();
        let ice_servers = ice
            .into_iter()
            .map(|s| RTCIceServer {
                urls: match s.urls {
                    Urls::One(u) => vec![u],
                    Urls::Many(v) => v,
                },
                username: s.username.unwrap_or_default(),
                credential: s.credential.unwrap_or_default(),
            })
            .collect();
        let pc = Arc::new(
            api.new_peer_connection(RTCConfiguration {
                ice_servers,
                bundle_policy: RTCBundlePolicy::MaxBundle,
                rtcp_mux_policy: RTCRtcpMuxPolicy::Require,
                ..Default::default()
            })
            .await?,
        );

        // külön "stream" azonosító a képnek és a hangnak: a néző nem szinkronizálja őket (kisebb késleltetés)
        let vtrack = Arc::new(TrackLocalStaticSample::new(h264_cap("640c1f"), "video".into(), "gs-video".into()));
        let atrack = Arc::new(TrackLocalStaticSample::new(opus_cap(), "audio".into(), "gs-audio".into()));
        let init = || Some(RTCRtpTransceiverInit { direction: RTCRtpTransceiverDirection::Sendonly, send_encodings: vec![] });
        let vt = pc.add_transceiver_from_track(vtrack.clone() as Arc<dyn TrackLocal + Send + Sync>, init()).await?;
        let at = pc.add_transceiver_from_track(atrack.clone() as Arc<dyn TrackLocal + Send + Sync>, init()).await?;
        let vsender = vt.sender().await;
        let asender = at.sender().await;

        let max = shared.max_bitrate();
        let st = Arc::new(PeerStats {
            bytes: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            rtt: AtomicU32::new(u32::MAX),
            loss: AtomicU32::new(0),
            target: AtomicU32::new(max.min(12_000_000)),
        });
        let (mon_tx, mon_rx) = watch::channel(mon);
        let peer = Arc::new(Peer { id: id.clone(), pc: pc.clone(), mon_tx, dcs: Mutex::new(HashMap::new()), st: st.clone(), shared: shared.clone() });

        // adatcsatornák: "ctl" megbízható/sorrendben, "mv" a leggyorsabb (nem ismétel)
        // "mic": a néző mikrofonja (bináris Opus csomagok) → virtuális mikrofon
        for (label, ordered, rexmit) in [("ctl", true, None), ("mv", false, Some(0u16)), ("mic", false, Some(0u16))] {
            let dc = pc
                .create_data_channel(label, Some(RTCDataChannelInit { ordered: Some(ordered), max_retransmits: rexmit, ..Default::default() }))
                .await?;
            let em = shared.emit.clone();
            let v = id.clone();
            let l = label.to_string();
            dc.on_open(Box::new(move || {
                em.emit("native-dc-open", json!({ "viewer": v, "label": l }));
                Box::pin(async {})
            }));
            let em = shared.emit.clone();
            let v = id.clone();
            let l = label.to_string();
            dc.on_close(Box::new(move || {
                em.emit("native-dc-close", json!({ "viewer": v, "label": l }));
                Box::pin(async {})
            }));
            let em = shared.emit.clone();
            let v = id.clone();
            let l = label.to_string();
            dc.on_message(Box::new(move |msg| {
                if l == "mic" {
                    if !msg.is_string {
                        crate::mic::push(&msg.data);
                    }
                } else if let Ok(s) = std::str::from_utf8(&msg.data) {
                    em.emit("native-dc", json!({ "viewer": v, "label": l, "data": s }));
                }
                Box::pin(async {})
            }));
            peer.dcs.lock().unwrap().insert(label.to_string(), dc);
        }

        let em = shared.emit.clone();
        let v = id.clone();
        pc.on_ice_candidate(Box::new(move |c: Option<RTCIceCandidate>| {
            let em = em.clone();
            let v = v.clone();
            Box::pin(async move {
                if let Some(c) = c {
                    if let Ok(init) = c.to_json() {
                        em.emit("native-ice", json!({ "viewer": v, "candidate": init }));
                    }
                }
            })
        }));
        let em = shared.emit.clone();
        let v = id.clone();
        pc.on_peer_connection_state_change(Box::new(move |s: RTCPeerConnectionState| {
            em.emit("native-state", json!({ "viewer": v, "state": s.to_string() }));
            Box::pin(async {})
        }));

        // kép küldése: a kiválasztott monitor kódolt képkockái
        rt.spawn(video_task(vtrack, mon_rx.clone(), shared.clone(), st.clone(), pc.clone()));
        // hang küldése
        rt.spawn(audio_task(atrack, shared.clone(), pc.clone()));
        // RTCP: kulcskocka-kérések, vételi jelentések (veszteség, RTT) → bitráta
        rt.spawn(rtcp_video(vsender, mon_rx, shared.clone(), st.clone()));
        rt.spawn(async move { while asender.read_rtcp().await.is_ok() {} });
        Ok(peer)
    }

    pub fn mon(&self) -> u32 {
        *self.mon_tx.borrow()
    }

    pub fn set_source(&self, mon: u32) {
        let _ = self.mon_tx.send(mon);
    }

    pub async fn offer(&self, ice_restart: bool) -> webrtc::error::Result<String> {
        let opts = if ice_restart { Some(RTCOfferOptions { ice_restart: true, voice_activity_detection: false }) } else { None };
        let offer = self.pc.create_offer(opts).await?;
        self.pc.set_local_description(offer).await?;
        Ok(self.pc.local_description().await.map(|d| d.sdp).unwrap_or_default())
    }

    pub async fn answer(&self, sdp: String) -> webrtc::error::Result<()> {
        self.pc.set_remote_description(RTCSessionDescription::answer(sdp)?).await
    }

    pub async fn candidate(&self, c: RTCIceCandidateInit) -> webrtc::error::Result<()> {
        if c.candidate.is_empty() || c.candidate.contains(".local ") {
            return Ok(());
        }
        self.pc.add_ice_candidate(c).await
    }

    pub async fn send(&self, label: &str, data: String) -> webrtc::error::Result<()> {
        let dc = self.dcs.lock().unwrap().get(label).cloned();
        if let Some(dc) = dc {
            dc.send_text(data).await?;
        }
        Ok(())
    }

    pub async fn route(&self) -> String {
        let pair = self.pc.sctp().transport().ice_transport().get_selected_candidate_pair().await;
        match pair {
            Some(p) => {
                let s = p.to_string();
                let typ = s.split_whitespace().nth(2).unwrap_or("");
                match typ {
                    "relay" => "TURN relé",
                    "host" => "Helyi hálózat",
                    "" => "—",
                    _ => "Közvetlen P2P",
                }
                .into()
            }
            None => "—".into(),
        }
    }

    pub async fn close(&self) {
        let _ = self.pc.close().await;
        let _ = self.shared; // a feladatok a pc lezárásakor maguktól leállnak
    }
}

/// a feliratkozó-számlálót karbantartó segéd (monitorváltáskor / leálláskor)
struct Sub(Arc<VideoPipe>);
impl Sub {
    fn new(p: Arc<VideoPipe>) -> Self {
        p.ctl.subs.fetch_add(1, Ordering::SeqCst);
        p.ctl.force_key.store(true, Ordering::SeqCst);
        Sub(p)
    }
}
impl Drop for Sub {
    fn drop(&mut self) {
        self.0.ctl.subs.fetch_sub(1, Ordering::SeqCst);
    }
}

fn closed(pc: &RTCPeerConnection) -> bool {
    matches!(pc.connection_state(), RTCPeerConnectionState::Closed | RTCPeerConnectionState::Failed)
}

async fn video_task(track: Arc<TrackLocalStaticSample>, mut mon_rx: watch::Receiver<u32>, shared: Arc<Shared>, st: Arc<PeerStats>, pc: Arc<RTCPeerConnection>) {
    let mut last = Instant::now();
    loop {
        if pc.connection_state() == RTCPeerConnectionState::Closed {
            return;
        }
        let mon = *mon_rx.borrow_and_update();
        let Some(pipe) = shared.pipe(mon) else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        let sub = Sub::new(pipe.clone());
        TARGETS.lock().unwrap().insert(Arc::as_ptr(&st) as usize, (pipe.mon.id, st.target.load(Ordering::Relaxed)));
        recompute_bitrate(&shared, &pipe);
        let mut rx = pipe.tx.subscribe();
        let mut got_key = false;
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                ch = mon_rx.changed() => {
                    if ch.is_err() { return; }
                    break;
                }
                _ = tick.tick() => {
                    if pc.connection_state() == RTCPeerConnectionState::Closed { return; }
                }
                f = rx.recv() => match f {
                    Ok(f) => {
                        if !got_key && !f.key { sub.0.ctl.force_key.store(true, Ordering::Relaxed); continue; }
                        got_key = true;
                        // RTP időbélyeg a valós eltelt idő alapján: a néző jitter-becslője így pontos
                        let now = Instant::now();
                        let dur = now.duration_since(last).max(Duration::from_millis(1));
                        last = now;
                        let len = f.data.len() as u64;
                        if track.write_sample(&Sample { data: f.data.clone(), duration: dur, ..Default::default() }).await.is_ok() {
                            st.bytes.fetch_add(len, Ordering::Relaxed);
                            st.frames.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => { got_key = false; sub.0.ctl.force_key.store(true, Ordering::Relaxed); }
                    Err(broadcast::error::RecvError::Closed) => { tokio::time::sleep(Duration::from_millis(200)).await; break; }
                }
            }
        }
        drop(sub);
    }
}

async fn audio_task(track: Arc<TrackLocalStaticSample>, shared: Arc<Shared>, pc: Arc<RTCPeerConnection>) {
    let mut cur: Option<Arc<crate::AudioBus>> = None;
    let mut rx: Option<broadcast::Receiver<Arc<crate::AudioPacket>>> = None;
    loop {
        if closed(&pc) && pc.connection_state() == RTCPeerConnectionState::Closed {
            return;
        }
        let bus = shared.audio.lock().unwrap().clone();
        let changed = match (&cur, &bus) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if changed {
            if let Some(a) = &cur {
                a.ctl.subs.fetch_sub(1, Ordering::SeqCst);
            }
            if let Some(b) = &bus {
                b.ctl.subs.fetch_add(1, Ordering::SeqCst);
            }
            rx = bus.as_ref().map(|b| b.tx.subscribe());
            cur = bus;
        }
        match rx.as_mut() {
            None => tokio::time::sleep(Duration::from_millis(300)).await,
            Some(r) => match tokio::time::timeout(Duration::from_millis(500), r.recv()).await {
                Ok(Ok(p)) => {
                    let _ = track.write_sample(&Sample { data: p.data.clone(), duration: p.dur, ..Default::default() }).await;
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    rx = None;
                    if let Some(a) = cur.take() {
                        a.ctl.subs.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                Err(_) => {}
            },
        }
    }
}

/// a monitor kódolójának bitrátája = a rá feliratkozott nézők közül a leggyengébb kapcsolat célértéke
pub(crate) fn recompute_bitrate(shared: &Shared, pipe: &VideoPipe) {
    let reg = TARGETS.lock().unwrap();
    let mut best: Option<u32> = None;
    for (mon, t) in reg.values() {
        if *mon == pipe.mon.id {
            best = Some(best.map_or(*t, |b| b.min(*t)));
        }
    }
    let max = shared.max_bitrate();
    let b = best.unwrap_or(max).min(max).max(300_000);
    pipe.ctl.bitrate.store(b, Ordering::Relaxed);
}

static TARGETS: std::sync::LazyLock<Mutex<HashMap<usize, (u32, u32)>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

async fn rtcp_video(sender: Arc<RTCRtpSender>, mon_rx: watch::Receiver<u32>, shared: Arc<Shared>, st: Arc<PeerStats>) {
    let key = Arc::as_ptr(&st) as usize;
    let mut min_rtt = u32::MAX;
    let mut last_adj = Instant::now();
    loop {
        let Ok((pkts, _)) = sender.read_rtcp().await else { break };
        let mon = *mon_rx.borrow();
        let pipe = shared.pipe(mon);
        for p in pkts {
            let any = p.as_any();
            if any.downcast_ref::<PictureLossIndication>().is_some() || any.downcast_ref::<FullIntraRequest>().is_some() {
                if let Some(pp) = &pipe {
                    pp.ctl.force_key.store(true, Ordering::Relaxed);
                }
            } else if let Some(rr) = any.downcast_ref::<ReceiverReport>() {
                for r in &rr.reports {
                    let loss = r.fraction_lost as f64 / 256.0;
                    st.loss.store((loss * 1000.0) as u32, Ordering::Relaxed);
                    let mut rtt_ms = None;
                    if r.last_sender_report != 0 {
                        let now = ntp_mid_now();
                        let rtt = now.wrapping_sub(r.last_sender_report).wrapping_sub(r.delay);
                        if rtt < 65536 * 5 {
                            let ms = (rtt as u64 * 1000 / 65536) as u32;
                            st.rtt.store(ms, Ordering::Relaxed);
                            min_rtt = min_rtt.min(ms);
                            rtt_ms = Some(ms);
                        }
                    }
                    // AIMD: veszteségnél vagy megugró késleltetésnél csökkentünk, egyébként lassan emelünk
                    if last_adj.elapsed() < Duration::from_millis(400) {
                        continue;
                    }
                    last_adj = Instant::now();
                    let max = shared.max_bitrate();
                    let cur = st.target.load(Ordering::Relaxed);
                    let congested = rtt_ms.map(|ms| ms > min_rtt.saturating_add(120)).unwrap_or(false);
                    let next = if loss > 0.10 {
                        (cur as f64 * 0.7) as u32
                    } else if loss > 0.03 || congested {
                        (cur as f64 * 0.88) as u32
                    } else if loss < 0.01 {
                        (cur as f64 * 1.08) as u32 + 150_000
                    } else {
                        cur
                    };
                    let next = next.clamp(800_000, max);
                    st.target.store(next, Ordering::Relaxed);
                    TARGETS.lock().unwrap().insert(key, (mon, next));
                    if let Some(pp) = &pipe {
                        recompute_bitrate(&shared, pp);
                    }
                }
            }
        }
    }
    TARGETS.lock().unwrap().remove(&key);
}

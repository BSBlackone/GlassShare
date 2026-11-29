//! Teszt: natív megosztó (host) a jelzőszerverhez csatlakozva. A néző a böngészős GlassShare.
//! cargo run --example host -- ws://localhost:8099
use futures_util::{SinkExt, StreamExt};
use gs_native::{Config, Emit, Engine, IceServer, MonRect, RTCIceCandidateInit};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

struct Em(mpsc::UnboundedSender<(String, Value)>);
impl Emit for Em {
    fn emit(&self, ev: &str, p: Value) { let _ = self.0.send((ev.to_string(), p)); }
}

#[tokio::main]
async fn main() {
    env_logger::init();
    let url = std::env::args().nth(1).unwrap_or("ws://localhost:8099".into());
    let (etx, mut erx) = mpsc::unbounded_channel();
    let eng = Arc::new(Engine::new(tokio::runtime::Handle::current(), Arc::new(Em(etx))));
    let mons = vec![
        MonRect { id: 0, x: 0, y: 0, w: 1280, h: 720, primary: true },
        MonRect { id: 1, x: 1280, y: 0, w: 1280, h: 720, primary: false },
    ];
    let info = eng.start(Config { fps: 60, bitrate_kbps: 8000, max_height: 0, audio: true, audio_kbps: 256 }, mons).unwrap();
    println!("START {info}");
    let (ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let (mut wtx, mut wrx) = ws.split();
    let (stx, mut srx) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move { while let Some(m) = srx.recv().await { let _ = wtx.send(Message::Text(m.to_string().into())).await; } });
    stx.send(json!({"type":"register","id":"111222333","name":"NativeHost"})).unwrap();
    let mut ice: Vec<IceServer> = vec![];
    let stx2 = stx.clone();
    let eng2 = eng.clone();
    tokio::spawn(async move {
        while let Some((ev, p)) = erx.recv().await {
            let v = p["viewer"].as_str().unwrap_or("").to_string();
            match ev.as_str() {
                "native-ice" => { println!("LOCAL {}", p["candidate"]["candidate"]); let _ = stx2.send(json!({"type":"signal","to":v,"data":{"candidate":p["candidate"]}})); }
                "native-dc-open" if p["label"] == "ctl" => {
                    let _ = eng2.send(&v, "ctl", json!({"t":"perm","on":true}).to_string()).await;
                    let _ = eng2.send(&v, "ctl", json!({"t":"mons","list":[{"id":0,"name":"DISPLAY1","w":1280,"h":720,"primary":true},{"id":1,"name":"DISPLAY2","w":1280,"h":720,"primary":false}],"active":0,"follow":true}).to_string()).await;
                    println!("EVENT {ev} {p}");
                }
                "native-dc" => {
                    println!("DC {}", p["data"]);
                    if let Ok(m) = serde_json::from_str::<Value>(p["data"].as_str().unwrap_or("")) {
                        if m["t"] == "mon" { let _ = eng2.set_source(&v, m["id"].as_u64().unwrap_or(0) as u32).await; }
                    }
                }
                _ => println!("EVENT {ev} {p}"),
            }
        }
    });
    let eng3 = eng.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            if let Ok(s) = eng3.stats("v").await { println!("STATS {s}"); }
        }
    });
    let mut viewer = String::new();
    while let Some(Ok(msg)) = wrx.next().await {
        let Message::Text(t) = msg else { continue };
        let m: Value = serde_json::from_str(&t).unwrap();
        match m["type"].as_str().unwrap_or("") {
            "registered" => { ice = serde_json::from_value(m["iceServers"].clone()).unwrap_or_default(); println!("REGISTERED {}", m["id"]); }
            "incoming" => {
                viewer = m["from"].as_str().unwrap().to_string();
                stx.send(json!({"type":"accept","to":viewer})).unwrap();
                let sdp = eng.offer(viewer.clone(), ice.clone(), 0, false).await.unwrap();
                stx.send(json!({"type":"signal","to":viewer,"data":{"sdp":{"type":"offer","sdp":sdp},"opts":{"bitrate":8,"audioBr":256},"name":"NativeHost"}})).unwrap();
                // statisztika kulcs egyszerűsítve
                let e = eng.clone(); let vv = viewer.clone();
                tokio::spawn(async move { loop { tokio::time::sleep(std::time::Duration::from_secs(2)).await; match e.stats(&vv).await { Ok(s) => println!("STATS {s}"), Err(_) => break } } });
            }
            "signal" => {
                let d = &m["data"];
                if d["sdp"].is_object() { eng.answer(&viewer, d["sdp"]["sdp"].as_str().unwrap().to_string()).await.unwrap(); println!("ANSWER set"); }
                else if d["candidate"].is_object() {
                    let c: RTCIceCandidateInit = serde_json::from_value(d["candidate"].clone()).unwrap();
                    println!("REMOTE {}", c.candidate); if let Err(e) = eng.candidate(&viewer, c).await { println!("cand err {e}"); }
                }
            }
            "hangup" => { eng.close(&viewer).await; println!("HANGUP"); }
            _ => {}
        }
    }
}

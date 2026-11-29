//! Teszt-híd: a natív motor parancsai WebSocketen (a böngészős felület így a valódi Rust motort hajtja)
use futures_util::{SinkExt, StreamExt};
use gs_native::{Config, Emit, Engine, MonRect};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

struct Em(mpsc::UnboundedSender<Value>);
impl Emit for Em {
    fn emit(&self, ev: &str, p: Value) { let _ = self.0.send(json!({"event": ev, "payload": p})); }
}

#[tokio::main]
async fn main() {
    env_logger::init();
    let l = tokio::net::TcpListener::bind("127.0.0.1:8777").await.unwrap();
    println!("bridge ready");
    while let Ok((s, _)) = l.accept().await {
        tokio::spawn(async move {
            let ws = tokio_tungstenite::accept_async(s).await.unwrap();
            let (mut tx, mut rx) = ws.split();
            let (otx, mut orx) = mpsc::unbounded_channel::<Value>();
            let eng = Arc::new(Engine::new(tokio::runtime::Handle::current(), Arc::new(Em(otx.clone()))));
            tokio::spawn(async move { while let Some(v) = orx.recv().await { if tx.send(Message::Text(v.to_string().into())).await.is_err() { break; } } });
            while let Some(Ok(Message::Text(t))) = rx.next().await {
                let m: Value = serde_json::from_str(&t).unwrap();
                let (id, cmd, a) = (m["id"].clone(), m["cmd"].as_str().unwrap_or("").to_string(), m["args"].clone());
                let eng = eng.clone();
                let otx = otx.clone();
                tokio::spawn(async move {
                    let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
                    let r: Result<Value, String> = match cmd.as_str() {
                        "start" => {
                            let cfg: Config = serde_json::from_value(a["cfg"].clone()).unwrap();
                            println!("START cfg {:?}", cfg);
                            let mons = vec![MonRect { id: 0, x: 0, y: 0, w: 1280, h: 720, primary: true }, MonRect { id: 1, x: 1280, y: 0, w: 1280, h: 720, primary: false }];
                            let e = eng.clone();
                            tokio::task::spawn_blocking(move || e.start(cfg, mons)).await.unwrap()
                        }
                        "stop" => { eng.stop().await; Ok(Value::Null) }
                        "offer" => eng.offer(s("viewer"), serde_json::from_value(a["ice"].clone()).unwrap_or_default(), a["mon"].as_u64().unwrap_or(0) as u32, a["restart"].as_bool().unwrap_or(false)).await.map(Value::from),
                        "answer" => eng.answer(&s("viewer"), s("sdp")).await.map(|_| Value::Null),
                        "candidate" => match serde_json::from_value(a["candidate"].clone()) { Ok(c) => eng.candidate(&s("viewer"), c).await.map(|_| Value::Null), Err(e) => Err(e.to_string()) },
                        "close" => { eng.close(&s("viewer")).await; Ok(Value::Null) }
                        "send" => eng.send(&s("viewer"), &s("label"), s("data")).await.map(|_| Value::Null),
                        "source" => { println!("SOURCE {}", a["mon"]); eng.set_source(&s("viewer"), a["mon"].as_u64().unwrap_or(0) as u32).await.map(|_| Value::Null) }
                        "stats" => eng.stats(&s("viewer")).await,
                        "config" => { eng.set_config(a["bitrate"].as_u64().unwrap_or(8000) as u32, a["fps"].as_u64().unwrap_or(60) as u32); Ok(Value::Null) }
                        "micStatus" => Ok(gs_native::mic::status()),
                        "micPacket" => { let d: Vec<u8> = serde_json::from_value(a["data"].clone()).unwrap_or_default(); gs_native::mic::push(&d); Ok(Value::Null) }
                        _ => Err("unknown".into()),
                    };
                    let _ = otx.send(match r { Ok(v) => json!({"id": id, "ok": v}), Err(e) => json!({"id": id, "err": e}) });
                });
            }
        });
    }
}

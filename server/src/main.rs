// GlassShare / GlassCam jelzőszerver
// A /cam címen a GlassCam telefonos oldalát is kiszolgálja (a telefon böngészőjéből így HTTPS-en fut).
// Csak a kapcsolatfelvételhez kell (azonosítók, ajánlat/válasz, ICE jelöltek).
// A kép, a hang és a vezérlés NEM megy át rajta: az közvetlenül (P2P) vagy TURN-ön keresztül folyik.
//
// Környezeti változók:
//   PORT            – figyelt port (alap: 8080)
//   TURN_URLS       – vesszővel elválasztva, pl. "turn:turn.pelda.hu:3478,turns:turn.pelda.hu:5349"
//   TURN_SECRET     – coturn "use-auth-secret" módhoz (ideiglenes jelszavakat generál)
//   TURN_USERNAME / TURN_CREDENTIAL – fix TURN felhasználónév/jelszó
mod notes;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;

const CAM_HTML: &str = include_str!("../static/cam.html");
const CAM_MANIFEST: &str = include_str!("../static/manifest.webmanifest");
const CAM_ICON: &str = include_str!("../static/icon.svg");
const NOTES_HTML: &str = include_str!("../static/notes.html");
const NOTES_MANIFEST: &str = include_str!("../static/notes.webmanifest");
const NOTES_ICON: &str = include_str!("../static/notes-icon.svg");
static CONN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

struct Client {
    tx: mpsc::UnboundedSender<Message>,
}
type Clients = Arc<Mutex<HashMap<String, Client>>>;

fn random_u64() -> u64 {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
    h.finish()
}

fn new_id(clients: &HashMap<String, Client>) -> String {
    loop {
        let id = (100_000_000 + random_u64() % 900_000_000).to_string();
        if !clients.contains_key(&id) {
            return id;
        }
    }
}

fn ice_servers(id: &str) -> Value {
    let mut list = vec![
        json!({ "urls": ["stun:stun.l.google.com:19302", "stun:stun1.l.google.com:19302"] }),
        json!({ "urls": "stun:stun.cloudflare.com:3478" }),
    ];
    let urls: Vec<String> = std::env::var("TURN_URLS").unwrap_or_default().split(',')
        .map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    if !urls.is_empty() {
        if let Ok(secret) = std::env::var("TURN_SECRET") {
            let expiry = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 24 * 3600;
            let username = format!("{expiry}:{id}");
            let mut mac = Hmac::<sha1::Sha1>::new_from_slice(secret.as_bytes()).unwrap();
            mac.update(username.as_bytes());
            let credential = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
            list.push(json!({ "urls": urls, "username": username, "credential": credential }));
        } else {
            list.push(json!({
                "urls": urls,
                "username": std::env::var("TURN_USERNAME").unwrap_or_default(),
                "credential": std::env::var("TURN_CREDENTIAL").unwrap_or_default(),
            }));
        }
    }
    Value::Array(list)
}

fn send(clients: &Clients, to: &str, msg: Value) -> bool {
    match clients.lock().unwrap().get(to) {
        Some(c) => c.tx.send(Message::Text(msg.to_string().into())).is_ok(),
        None => false,
    }
}

async fn handle(stream: TcpStream, clients: Clients, notes: notes::Notes) {
    // Sima HTTP kérés (pl. tárhely health check) → rövid JSON válasz
    let mut buf = [0u8; 2048];
    let n = match tokio::time::timeout(Duration::from_secs(10), stream.peek(&mut buf)).await {
        Ok(Ok(n)) => n,
        _ => return,
    };
    let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
    if !head.contains("upgrade: websocket") {
        // GlassCam telefonos oldal
        let path = head.split_whitespace().nth(1).unwrap_or("/").split(['?', '#']).next().unwrap_or("/").to_string();
        let page: Option<(&str, &[u8])> = match path.as_str() {
            "/cam" | "/cam/" | "/cam/index.html" => Some(("text/html; charset=utf-8", CAM_HTML.as_bytes())),
            "/cam/manifest.webmanifest" => Some(("application/manifest+json", CAM_MANIFEST.as_bytes())),
            "/cam/icon.svg" => Some(("image/svg+xml", CAM_ICON.as_bytes())),
            "/notes" | "/notes/" | "/notes/index.html" => Some(("text/html; charset=utf-8", NOTES_HTML.as_bytes())),
            "/notes/manifest.webmanifest" => Some(("application/manifest+json", NOTES_MANIFEST.as_bytes())),
            "/notes/icon.svg" => Some(("image/svg+xml", NOTES_ICON.as_bytes())),
            _ => None,
        };
        if let Some((ctype, body)) = page {
            // a teljes kérést elolvassuk, hogy a kapcsolat szépen záruljon
            let mut s = stream;
            let mut sink = vec![0u8; n];
            let _ = tokio::io::AsyncReadExt::read(&mut s, &mut sink).await;
            let hdr = format!("HTTP/1.1 200 OK\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\ncache-control: no-cache\r\nx-content-type-options: nosniff\r\nconnection: close\r\n\r\n", body.len());
            let _ = s.write_all(hdr.as_bytes()).await;
            let _ = s.write_all(body).await;
            let _ = s.shutdown().await;
            return;
        }
        let online = clients.lock().unwrap().len();
        let (nn, ns) = notes::stats(&notes);
        let body = json!({ "ok": true, "name": "GlassShare signaling", "cam": "/cam", "notes": "/notes", "online": online, "noteRooms": nn, "noteClients": ns }).to_string();
        let resp = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body);
        let mut s = stream;
        let _ = s.write_all(resp.as_bytes()).await;
        let _ = s.shutdown().await;
        return;
    }

    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(8 * 1024 * 1024);
    cfg.max_frame_size = Some(8 * 1024 * 1024);
    let ws = match tokio_tungstenite::accept_async_with_config(stream, Some(cfg)).await {
        Ok(ws) => ws,
        Err(_) => return,
    };
    let (mut sink, mut source) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();

    // író feladat + életjel
    let writer = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(25));
        tick.tick().await;
        loop {
            tokio::select! {
                m = rx.recv() => match m {
                    Some(m) => if sink.send(m).await.is_err() { break },
                    None => break,
                },
                _ = tick.tick() => if sink.send(Message::Ping(Vec::new().into())).await.is_err() { break },
            }
        }
        let _ = sink.close().await;
    });

    let mut my_id: Option<String> = None;
    let mut my_name = String::new();
    let mut nconn = notes::Conn::new(CONN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));

    loop {
        let msg = match tokio::time::timeout(Duration::from_secs(70), source.next()).await {
            Ok(Some(Ok(m))) => m,
            _ => break,
        };
        let text = match msg {
            Message::Text(t) => t.to_string(),
            Message::Close(_) => break,
            _ => continue,
        };
        let v: Value = match serde_json::from_str(&text) { Ok(v) => v, Err(_) => continue };
        // GlassHub Notes üzenetek (külön "t" mező)
        if v.get("t").is_some() {
            notes::handle(&notes, &mut nconn, &tx, &v);
            continue;
        }
        let typ = v["type"].as_str().unwrap_or("");

        if typ == "register" {
            if my_id.is_some() { continue; }
            my_name = v["name"].as_str().unwrap_or("").chars().take(40).collect();
            let id = {
                let mut map = clients.lock().unwrap();
                let wanted = v["id"].as_str().filter(|s| s.len() == 9 && s.chars().all(|c| c.is_ascii_digit()));
                // ha a kért azonosító "beragadt" (régi, halott kapcsolat), átvesszük
                if let Some(w) = wanted {
                    if map.get(w).map(|c| c.tx.is_closed()).unwrap_or(false) { map.remove(w); }
                }
                let id = match wanted { Some(w) if !map.contains_key(w) => w.to_string(), _ => new_id(&map) };
                map.insert(id.clone(), Client { tx: tx.clone() });
                id
            };
            let _ = tx.send(Message::Text(json!({ "type": "registered", "id": id, "iceServers": ice_servers(&id) }).to_string().into()));
            my_id = Some(id);
            continue;
        }

        let Some(me) = my_id.clone() else { continue };
        let to = v["to"].as_str().unwrap_or("").to_string();
        match typ {
            "connect" => {
                if to == me || !send(&clients, &to, json!({ "type": "incoming", "from": me, "name": my_name })) {
                    let _ = tx.send(Message::Text(json!({ "type": "error", "code": "offline", "to": to }).to_string().into()));
                }
            }
            "accept" | "reject" | "signal" | "hangup" => {
                let out = json!({ "type": typ, "from": me, "name": my_name, "data": v["data"] });
                if !send(&clients, &to, out) {
                    let _ = tx.send(Message::Text(json!({ "type": "error", "code": "offline", "to": to }).to_string().into()));
                }
            }
            "ping" => { let _ = tx.send(Message::Text(json!({ "type": "pong" }).to_string().into())); }
            _ => {}
        }
    }

    if let Some(id) = my_id {
        let mut map = clients.lock().unwrap();
        if map.get(&id).map(|c| c.tx.same_channel(&tx)).unwrap_or(false) {
            map.remove(&id);
        }
    }
    notes::disconnect(&notes, &nconn);
    drop(tx);
    writer.abort();
}

#[tokio::main]
async fn main() {
    let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8080);
    let listener = TcpListener::bind(("0.0.0.0", port)).await.expect("A port foglalt vagy nem elérhető");
    println!("GlassShare jelzőszerver fut: ws://0.0.0.0:{port}");
    println!("(Ezt az ablakot hagyd nyitva. Bezárás: Ctrl+C)");
    let clients: Clients = Arc::new(Mutex::new(HashMap::new()));
    let notes = notes::new_state();
    loop {
        if let Ok((stream, _)) = listener.accept().await {
            let _ = stream.set_nodelay(true);
            tokio::spawn(handle(stream, clients.clone(), notes.clone()));
        }
    }
}

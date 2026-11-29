// GlassHub Notes – közös, élő jegyzetek szinkronja
//
// A szerver csak továbbít és ideiglenesen tárol (a Render ingyenes csomagjában nincs tartós lemez):
// minden résztvevő gépe/telefonja a teljes jegyzetet megőrzi, és újracsatlakozáskor visszatölti.
// A jegyzet tartalma Yjs (CRDT) frissítések sorozata – a szerver nem érti, csak sorban tárolja és szétküldi.
//
// Jogosultság: a jegyzet azonosítója a tulajdonos Ed25519 nyilvános kulcsát tartalmazza ("<kulcs>.<véletlen>").
// A tagok listáját (ACL) a tulajdonos aláírja; mindenki magánál tartja, így a szerver újraindulás után is ellenőrizni tudja.
// Belépés: a tag titkos tokenjének SHA-512 lenyomata (első 32 bájt) szerepel a legfrissebb aláírt ACL-ben.
// Visszavonás: a tulajdonos új (nagyobb verziójú) ACL-t ír alá a tag nélkül – a szerver azonnal kirúgja.
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha512};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const MAX_NOTES: usize = 20_000;
const MAX_LOG_BYTES: usize = 24 * 1024 * 1024;
const COMPACT_AFTER: usize = 400;
const MAX_REL_BYTES: usize = 1024 * 1024;
const INVITE_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const CODE_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

struct Sub {
    tx: mpsc::UnboundedSender<Message>,
    h: String,
}
struct Acl {
    body: String,
    sig: String,
    v: u64,
    members: HashMap<String, String>, // lenyomat → szerep
}
struct Note {
    acl: Acl,
    log: VecDeque<(u64, String)>,
    seq: u64,
    bytes: usize,
    subs: HashMap<u64, Sub>,
    last: Instant,
}
struct Invite {
    note: String,
    token: String,
    expires: Instant,
}
#[derive(Default)]
pub struct State {
    notes: HashMap<String, Note>,
    invites: HashMap<String, Invite>,
}
pub type Notes = Arc<Mutex<State>>;

pub fn new_state() -> Notes {
    Arc::new(Mutex::new(State::default()))
}

/// egy kapcsolat jegyzetes állapota
pub struct Conn {
    pub id: u64,
    joined: HashSet<String>,
}
impl Conn {
    pub fn new(id: u64) -> Self {
        Conn { id, joined: HashSet::new() }
    }
}

pub fn token_hash(token: &str) -> String {
    let d = Sha512::digest(token.as_bytes());
    URL_SAFE_NO_PAD.encode(&d[..32])
}

fn note_key(note: &str) -> Option<VerifyingKey> {
    let (k, rest) = note.split_once('.')?;
    if rest.is_empty() || rest.len() > 32 || !rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    let b = URL_SAFE_NO_PAD.decode(k).ok()?;
    VerifyingKey::from_bytes(&b.try_into().ok()?).ok()
}

/// aláírt ACL ellenőrzése: { body: "<json>", sig: "<base64>" }
fn parse_acl(note: &str, v: &Value) -> Option<Acl> {
    let body = v["body"].as_str()?;
    let sig = v["sig"].as_str()?;
    if body.len() > 64 * 1024 {
        return None;
    }
    let key = note_key(note)?;
    let sb: [u8; 64] = STANDARD.decode(sig).ok()?.try_into().ok()?;
    key.verify(body.as_bytes(), &Signature::from_bytes(&sb)).ok()?;
    let b: Value = serde_json::from_str(body).ok()?;
    if b["note"].as_str()? != note {
        return None;
    }
    let mut members = HashMap::new();
    for m in b["members"].as_array()? {
        members.insert(m["h"].as_str()?.to_string(), m["role"].as_str().unwrap_or("edit").to_string());
    }
    Some(Acl { body: body.to_string(), sig: sig.to_string(), v: b["v"].as_u64()?, members })
}

fn acl_json(a: &Acl) -> Value {
    json!({ "body": a.body, "sig": a.sig })
}

fn out(tx: &mpsc::UnboundedSender<Message>, v: Value) {
    let _ = tx.send(Message::Text(v.to_string().into()));
}

fn random_code(st: &State) -> String {
    loop {
        let mut b = [0u8; 8];
        getrandom(&mut b);
        let s: String = b.iter().map(|x| CODE_CHARS[(*x as usize) % CODE_CHARS.len()] as char).collect();
        let code = format!("{}-{}", &s[..4], &s[4..]);
        if !st.invites.contains_key(&code) {
            return code;
        }
    }
}
fn getrandom(buf: &mut [u8]) {
    use std::hash::{BuildHasher, Hasher};
    for chunk in buf.chunks_mut(8) {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let r = h.finish().to_le_bytes();
        chunk.copy_from_slice(&r[..chunk.len()]);
    }
}

/// új ACL érvényesítése: a kikerült tagok kirúgása, a többiek értesítése, a lejárt meghívók törlése
fn apply_acl(st: &mut State, note: &str, acl: Acl) {
    let Some(n) = st.notes.get_mut(note) else { return };
    if acl.v <= n.acl.v {
        return;
    }
    n.acl = acl;
    let aj = acl_json(&n.acl);
    let gone: Vec<u64> = n.subs.iter().filter(|(_, s)| !n.acl.members.contains_key(&s.h)).map(|(k, _)| *k).collect();
    for k in gone {
        if let Some(s) = n.subs.remove(&k) {
            out(&s.tx, json!({ "t": "n_err", "note": note, "code": "revoked", "acl": aj }));
        }
    }
    for s in n.subs.values() {
        out(&s.tx, json!({ "t": "n_acl", "note": note, "acl": aj }));
    }
    let members = n.acl.members.clone();
    st.invites.retain(|_, i| i.note != note || members.contains_key(&token_hash(&i.token)));
}

/// true, ha az üzenetet a jegyzet-modul kezelte
pub fn handle(notes: &Notes, conn: &mut Conn, tx: &mpsc::UnboundedSender<Message>, v: &Value) -> bool {
    let t = v["t"].as_str().unwrap_or("");
    if !t.starts_with("n_") {
        return false;
    }
    let note = v["note"].as_str().unwrap_or("").to_string();
    let mut st = notes.lock().unwrap();
    let st = &mut *st;
    match t {
        "n_join" => {
            let token = v["token"].as_str().unwrap_or("");
            let h = token_hash(token);
            let offered = parse_acl(&note, &v["acl"]);
            if !st.notes.contains_key(&note) {
                let Some(acl) = offered else {
                    out(tx, json!({ "t": "n_err", "note": note, "code": "badacl" }));
                    return true;
                };
                if st.notes.len() >= MAX_NOTES {
                    // a legrégebben használt, üres jegyzet kiürítése (a kliensek úgyis visszatöltik)
                    if let Some(old) = st.notes.iter().filter(|(_, n)| n.subs.is_empty()).min_by_key(|(_, n)| n.last).map(|(k, _)| k.clone()) {
                        st.notes.remove(&old);
                    } else {
                        out(tx, json!({ "t": "n_err", "note": note, "code": "full" }));
                        return true;
                    }
                }
                st.notes.insert(note.clone(), Note { acl, log: VecDeque::new(), seq: 0, bytes: 0, subs: HashMap::new(), last: Instant::now() });
            } else if let Some(acl) = offered {
                apply_acl(st, &note, acl);
            }
            let n = st.notes.get_mut(&note).unwrap();
            if !n.acl.members.contains_key(&h) {
                out(tx, json!({ "t": "n_err", "note": note, "code": "revoked", "acl": acl_json(&n.acl) }));
                return true;
            }
            n.last = Instant::now();
            n.subs.insert(conn.id, Sub { tx: tx.clone(), h });
            conn.joined.insert(note.clone());
            let log: Vec<&String> = n.log.iter().map(|(_, s)| s).collect();
            out(tx, json!({ "t": "n_joined", "note": note, "acl": acl_json(&n.acl), "log": log, "seq": n.seq, "peers": n.subs.len() - 1, "me": conn.id }));
        }
        "n_up" | "n_aw" => {
            let u = v["u"].as_str().unwrap_or("");
            if u.is_empty() || !conn.joined.contains(&note) {
                return true;
            }
            let Some(n) = st.notes.get_mut(&note) else { return true };
            if !n.subs.contains_key(&conn.id) {
                conn.joined.remove(&note);
                return true;
            }
            n.last = Instant::now();
            let msg = Message::Text(json!({ "t": t, "note": note, "u": u }).to_string().into());
            if t == "n_up" {
                if n.bytes + u.len() > MAX_LOG_BYTES {
                    out(tx, json!({ "t": "n_compact_req", "note": note, "seq": n.seq }));
                }
                n.log.push_back((n.seq, u.to_string()));
                n.seq += 1;
                n.bytes += u.len();
                if n.log.len() > COMPACT_AFTER && n.log.len() % 100 == 1 {
                    // a küldő biztosan ismeri az eddigi összes frissítést (sorrendben kapta meg őket)
                    out(tx, json!({ "t": "n_compact_req", "note": note, "seq": n.seq }));
                }
            }
            for (k, s) in &n.subs {
                if *k != conn.id {
                    let _ = s.tx.send(msg.clone());
                }
            }
        }
        "n_rel" => {
            // közvetlen üzenet a dokumentum többi résztvevőjének (pl. fájlátvitel, WebRTC jelzés) – nem tárolódik
            let d = &v["d"];
            if d.is_null() || !conn.joined.contains(&note) {
                return true;
            }
            let Some(n) = st.notes.get_mut(&note) else { return true };
            if !n.subs.contains_key(&conn.id) {
                conn.joined.remove(&note);
                return true;
            }
            let body = json!({ "t": "n_rel", "note": note, "from": conn.id, "d": d }).to_string();
            if body.len() > MAX_REL_BYTES {
                out(tx, json!({ "t": "n_err", "note": note, "code": "toolarge" }));
                return true;
            }
            n.last = Instant::now();
            let msg = Message::Text(body.into());
            match v["to"].as_u64() {
                Some(to) => {
                    if let Some(s) = n.subs.get(&to) {
                        let _ = s.tx.send(msg);
                    }
                }
                None => {
                    for (k, s) in &n.subs {
                        if *k != conn.id {
                            let _ = s.tx.send(msg.clone());
                        }
                    }
                }
            }
        }
        "n_compact" => {
            let u = v["u"].as_str().unwrap_or("");
            let upto = v["upto"].as_u64().unwrap_or(0);
            if u.is_empty() || !conn.joined.contains(&note) {
                return true;
            }
            let Some(n) = st.notes.get_mut(&note) else { return true };
            if upto == 0 || upto > n.seq || !n.subs.contains_key(&conn.id) {
                return true;
            }
            while n.log.front().map(|(s, _)| *s < upto).unwrap_or(false) {
                let (_, x) = n.log.pop_front().unwrap();
                n.bytes -= x.len();
            }
            n.log.push_front((upto - 1, u.to_string()));
            n.bytes += u.len();
        }
        "n_acl" => {
            let Some(acl) = parse_acl(&note, &v["acl"]) else {
                out(tx, json!({ "t": "n_err", "note": note, "code": "badacl" }));
                return true;
            };
            if st.notes.contains_key(&note) {
                apply_acl(st, &note, acl);
            } else if st.notes.len() < MAX_NOTES {
                st.notes.insert(note.clone(), Note { acl, log: VecDeque::new(), seq: 0, bytes: 0, subs: HashMap::new(), last: Instant::now() });
            }
        }
        "n_invite" => {
            // csak a tulajdonos hozhat létre meghívót, és a token lenyomatának már az ACL-ben kell lennie
            let token = v["token"].as_str().unwrap_or("").to_string();
            let Some(n) = st.notes.get(&note) else { return true };
            let owner = n.subs.get(&conn.id).map(|s| n.acl.members.get(&s.h).map(|r| r == "owner").unwrap_or(false)).unwrap_or(false);
            if !owner || token.len() < 16 || !n.acl.members.contains_key(&token_hash(&token)) {
                out(tx, json!({ "t": "n_err", "note": note, "code": "noinvite" }));
                return true;
            }
            let now = Instant::now();
            st.invites.retain(|_, i| i.expires > now);
            let wanted = v["code"].as_str().map(|c| c.to_uppercase());
            let code = match wanted {
                Some(c) if c.len() == 9 && st.invites.get(&c).map(|i| i.token == token).unwrap_or(true) => c,
                _ => random_code(st),
            };
            st.invites.insert(code.clone(), Invite { note: note.clone(), token: token.clone(), expires: now + INVITE_TTL });
            out(tx, json!({ "t": "n_invited", "note": note, "code": code, "h": token_hash(&token) }));
        }
        "n_redeem" => {
            let code: String = v["code"].as_str().unwrap_or("").to_uppercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            let code = if code.len() == 8 { format!("{}-{}", &code[..4], &code[4..]) } else { code };
            let now = Instant::now();
            st.invites.retain(|_, i| i.expires > now);
            let Some(inv) = st.invites.remove(&code) else {
                out(tx, json!({ "t": "n_err", "code": "badcode" }));
                return true;
            };
            let Some(n) = st.notes.get(&inv.note) else {
                out(tx, json!({ "t": "n_err", "code": "badcode" }));
                return true;
            };
            let name: String = v["name"].as_str().unwrap_or("").chars().take(40).collect();
            let h = token_hash(&inv.token);
            out(tx, json!({ "t": "n_redeemed", "note": inv.note, "token": inv.token, "acl": acl_json(&n.acl), "code": code }));
            // a tulajdonos megtudja, ki fogadta el a meghívót (a nevet ő írja be az ACL-be)
            for s in n.subs.values() {
                if n.acl.members.get(&s.h).map(|r| r == "owner").unwrap_or(false) {
                    out(&s.tx, json!({ "t": "n_accepted", "note": inv.note, "h": h, "name": name, "code": code }));
                }
            }
        }
        "n_leave" => {
            conn.joined.remove(&note);
            if let Some(n) = st.notes.get_mut(&note) {
                n.subs.remove(&conn.id);
            }
        }
        _ => {}
    }
    true
}

/// kapcsolat bontásakor
pub fn disconnect(notes: &Notes, conn: &Conn) {
    let mut st = notes.lock().unwrap();
    for note in &conn.joined {
        if let Some(n) = st.notes.get_mut(note) {
            n.subs.remove(&conn.id);
        }
    }
}

pub fn stats(notes: &Notes) -> (usize, usize) {
    let st = notes.lock().unwrap();
    (st.notes.len(), st.notes.values().map(|n| n.subs.len()).sum())
}

// GlassShare – alkalmazás logika (jelzés + WebRTC + felület)
'use strict';
const $ = s => document.querySelector(s);
const $$ = s => [...document.querySelectorAll(s)];
const TAURI = window.__TAURI__;
const api = TAURI ? (() => {
  const inv = TAURI.core.invoke, win = () => TAURI.window.getCurrentWindow();
  return {
    tauri: true,
    info: () => inv('app_info'),
    minimize: () => win().minimize(),
    maximize: () => win().toggleMaximize(),
    close: () => win().destroy(),
    fullscreen: on => win().setFullscreen(!!on),
    attention: () => win().requestUserAttention(2).catch(() => {}),
    monitors: () => inv('monitors'),
    windowRect: hwnd => inv('window_rect', { hwnd }),
    setTarget: target => inv('set_target', { target }),
    input: ev => inv('send_input', { ev }),
    inputOn: (ev, target) => inv('send_input_on', { ev, target }),
    status: () => inv('status'),
    releaseAll: () => inv('release_all'),
    installUpdate: url => inv('install_update', { url }),
    micPacket: data => inv('mic_packet', { data: Array.from(data) }),
    micStatus: () => inv('mic_status'),
    openUrl: url => inv('open_url', { url }),
    onWinState() {},
    // natív motor: DXGI rögzítés + hardveres kódoló + saját WebRTC küldő (Rust)
    native: {
      start: cfg => inv('native_start', { cfg }),
      stop: () => inv('native_stop'),
      offer: (viewer, ice, mon, restart) => inv('native_offer', { viewer, ice, mon, restart: !!restart }),
      answer: (viewer, sdp) => inv('native_answer', { viewer, sdp }),
      candidate: (viewer, candidate) => inv('native_candidate', { viewer, candidate }),
      close: viewer => inv('native_close', { viewer }),
      send: (viewer, label, data) => inv('native_send', { viewer, label, data }),
      source: (viewer, mon) => inv('native_source', { viewer, mon }),
      stats: viewer => inv('native_stats', { viewer }),
      config: (bitrate, fps) => inv('native_config', { bitrate, fps }),
      on: (ev, fn) => TAURI.event.listen(ev, e => fn(e.payload)),
    },
  };
})() : {
  // böngészős előnézet / teszt (Tauri nélkül)
  tauri: false,
  native: window.__native || null,
  info: async () => ({ hostname: 'Böngésző', version: 'dev' }),
  minimize() {}, maximize() {}, close() {}, fullscreen() {}, attention() {}, onWinState() {},
  monitors: async () => window.__mons || [{ id: 0, name: 'DISPLAY1', rect: { x: 0, y: 0, w: 1920, h: 1080 }, primary: true }],
  status: async () => ({ cursor: window.__cursor ?? 0, local_active: !!window.__busy }),
  inputOn: async (ev, target) => { (window.__inputLog = window.__inputLog || []).push({ ...ev, target }); },
  windowRect: async () => null, setTarget: async () => {}, input: async ev => { (window.__inputLog = window.__inputLog || []).push(ev); }, releaseAll: async () => {},
  micPacket: async data => { if (window.__native && window.__native.micPacket) return window.__native.micPacket(Array.from(data)); window.__micPkts = (window.__micPkts || 0) + 1; },
  micStatus: async () => window.__native && window.__native.micStatus ? window.__native.micStatus() : (window.__micStatus || { device: null, running: false, packets: window.__micPkts || 0 }),
  openUrl: async url => { window.open(url, '_blank'); },
};

/* ================= beállítások ================= */
const DEFAULTS = {
  server: 'wss://glassshare-signal.onrender.com', preset: 'balanced', res: 'native', fps: 60, bitrate: 20,
  codec: 'H264', audioBr: 320, fx: true, tilt: true, name: '', audio: true, allowControl: true, multiMon: true, updateRepo: 'BSBlackone/GlassShare', engine: 'native', micId: '',
};
const S = Object.assign({}, DEFAULTS, safeJSON(localStorage.getItem('gs.settings')) || {});
// régi alapértelmezett cím → új (Render) alapértelmezett
if (!S.server || S.server === 'ws://localhost:8080') S.server = DEFAULTS.server;
if (!S.updateRepo || S.updateRepo.toLowerCase().startsWith("blackone111/")) S.updateRepo = DEFAULTS.updateRepo; // régi GitHub név → új
// https:// / http:// címet is elfogadunk, és WebSocket címmé alakítjuk
function wsUrl(u) {
  u = String(u || '').trim().replace(/\/+$/, '');
  if (/^https:\/\//i.test(u)) return 'wss://' + u.slice(8);
  if (/^http:\/\//i.test(u)) return 'ws://' + u.slice(7);
  if (!/^wss?:\/\//i.test(u)) return 'wss://' + u;
  return u;
}
function saveSettings() { try { localStorage.setItem('gs.settings', JSON.stringify(S)); } catch {} }
function safeJSON(s) { try { return JSON.parse(s); } catch { return null; } }
const PRESETS = {
  speed: { hint: 'motion', degradation: 'maintain-framerate' },
  balanced: { hint: 'motion', degradation: 'maintain-framerate' },
  quality: { hint: 'detail', degradation: 'maintain-resolution' },
};

/* ================= segédek ================= */
const fmtId = id => String(id || '').replace(/\D/g, '').replace(/(\d{3})(?=\d)/g, '$1 ').trim();
const fmtBits = b => b >= 1e6 ? (b / 1e6).toFixed(1) + ' Mbit/s' : Math.round(b / 1e3) + ' kbit/s';
function toast(text, kind = '') {
  const t = document.createElement('div');
  t.className = 'toast ' + kind;
  t.innerHTML = '<i></i><span></span>';
  t.lastChild.textContent = text;
  $('#toasts').appendChild(t);
  setTimeout(() => { t.classList.add('out'); setTimeout(() => t.remove(), 400); }, 4200);
}
function openModal(el) { el.classList.remove('hidden', 'closing'); }
function closeModal(el) {
  if (el.classList.contains('hidden')) return;
  el.classList.add('closing');
  setTimeout(() => { el.classList.add('hidden'); el.classList.remove('closing'); }, 300);
}

/* ================= jelzőszerver kliens ================= */
const signal = (() => {
  let ws = null, retry = 0, pingT = null, handlers = {}, wantUrl = null, closedByUs = false;
  const pill = $('#serverPill');
  function setPill(state, text) { pill.className = 'server-pill ' + state; pill.lastChild.textContent = text; }
  function connect(url) {
    wantUrl = url;
    if (ws) { closedByUs = true; ws.close(); }
    closedByUs = false;
    setPill('', 'Kapcsolódás…');
    let sock;
    try { sock = new WebSocket(url); } catch (e) { setPill('bad', 'Hibás szervercím'); return; }
    ws = sock;
    sock.onopen = () => {
      retry = 0;
      sock.send(JSON.stringify({ type: 'register', id: localStorage.getItem('gs.id') || undefined, name: S.name }));
      clearInterval(pingT);
      pingT = setInterval(() => send({ type: 'ping' }), 20000);
    };
    sock.onmessage = e => {
      const msg = safeJSON(e.data);
      if (!msg) return;
      if (msg.type === 'registered') setPill('ok', 'Online');
      (handlers[msg.type] || []).forEach(fn => fn(msg));
    };
    sock.onclose = () => {
      if (sock !== ws) return;
      clearInterval(pingT);
      if (closedByUs) return;
      setPill('bad', 'Offline – újrapróbálás');
      const delay = Math.min(15000, 1000 * 2 ** retry++);
      setTimeout(() => { if (ws === sock) connect(wantUrl); }, delay);
    };
  }
  function send(msg) { if (ws && ws.readyState === 1) { ws.send(JSON.stringify(msg)); return true; } return false; }
  function on(type, fn) { (handlers[type] = handlers[type] || []).push(fn); }
  return { connect, send, on, get online() { return ws && ws.readyState === 1; } };
})();

let myId = null;
let iceServers = [{ urls: 'stun:stun.l.google.com:19302' }];

signal.on('registered', msg => {
  myId = msg.id;
  iceServers = msg.iceServers || iceServers;
  localStorage.setItem('gs.id', msg.id);
  renderMyId(msg.id);
});

function renderMyId(id) {
  const box = $('#myIdDigits');
  box.innerHTML = '';
  [...fmtId(id)].forEach((ch, i) => {
    const s = document.createElement('span');
    if (ch === ' ') { s.className = 'gap'; } else { s.className = 'd'; s.textContent = ch; s.style.animationDelay = i * 45 + 'ms'; }
    box.appendChild(s);
  });
}

/* ================= SDP finomhangolás ================= */
function mungeSdp(sdp, opts) {
  const lines = sdp.split('\r\n');
  const rtpmap = {};
  for (const l of lines) {
    const m = l.match(/^a=rtpmap:(\d+) ([\w-]+)\/(\d+)/);
    if (m) rtpmap[m[1]] = m[2].toUpperCase();
  }
  const setParams = (pt, add) => {
    const idx = lines.findIndex(l => l.startsWith(`a=fmtp:${pt} `));
    const cur = {};
    if (idx >= 0) lines[idx].slice(`a=fmtp:${pt} `.length).split(';').forEach(kv => { const [k, v] = kv.split('='); if (k) cur[k.trim()] = v; });
    Object.assign(cur, add);
    const line = `a=fmtp:${pt} ` + Object.entries(cur).map(([k, v]) => v === undefined ? k : `${k}=${v}`).join(';');
    if (idx >= 0) lines[idx] = line;
    else { const r = lines.findIndex(l => l.startsWith(`a=rtpmap:${pt} `)); lines.splice(r + 1, 0, line); }
  };
  for (const [pt, name] of Object.entries(rtpmap)) {
    if (name === 'OPUS') {
      setParams(pt, { stereo: 1, 'sprop-stereo': 1, maxaveragebitrate: opts.audioBr * 1000, maxplaybackrate: 48000, useinbandfec: 1, usedtx: 0, minptime: 10 });
    } else if (['H264', 'H265', 'VP8', 'VP9', 'AV1'].includes(name)) {
      const max = Math.round(opts.bitrate * 1000);
      setParams(pt, { 'x-google-start-bitrate': Math.round(max * .6), 'x-google-max-bitrate': max });
    }
  }
  return lines.join('\r\n');
}

/* ================= MEGOSZTÓ (host) oldal ================= */
const host = {
  stream: null,     // az összes rögzített sáv (leállításhoz)
  srcs: [],         // [{ kind: 'screen'|'window', track, mon, hwnd, name }]
  audio: null,      // rendszerhang sáv
  peers: new Map(), // viewerId -> { pc, video, audio, ctl, mv, control, src, follow, pending: [] }
  queue: [],
  monitors: [],
  cursorMon: null,
  busy: false,
  native: null,     // natív motor adatai (kódoló neve, monitorok), ha az fut
};

function captureConstraints() {
  const v = { frameRate: { ideal: +S.fps, max: +S.fps }, cursor: 'always' };
  if (S.res !== 'native') v.height = { max: +S.res };
  return v;
}

// A rendszer saját képernyőválasztója jelenik meg (képernyő / ablak + "Rendszerhang megosztása" pipa)
async function startCapture(withAudio) {
  const audio = withAudio ? { echoCancellation: false, noiseSuppression: false, autoGainControl: false, channelCount: 2, sampleRate: 48000, suppressLocalAudioPlayback: false } : false;
  const opts = { video: captureConstraints(), audio, systemAudio: withAudio ? 'include' : 'exclude', selfBrowserSurface: 'exclude', surfaceSwitching: 'exclude', monitorTypeSurfaces: 'include' };
  let stream;
  try { stream = await navigator.mediaDevices.getDisplayMedia(opts); }
  catch (e) {
    if (e.name === 'NotAllowedError' || e.name === 'AbortError') throw e;
    console.warn('getDisplayMedia, második próbálkozás egyszerűbb beállításokkal', e);
    stream = await navigator.mediaDevices.getDisplayMedia({ video: true, audio: !!withAudio });
  }
  const vt = stream.getVideoTracks()[0];
  if (vt) {
    vt.contentHint = PRESETS[S.preset].hint;
    vt.addEventListener('ended', () => { if (host.srcs.some(x => x.track === vt)) stopSharing(); });
  }
  const at = stream.getAudioTracks()[0];
  if (at) at.contentHint = 'music';
  if (withAudio && !at) toast('Nincs hang: a választóban pipáld be a „Rendszerhang megosztása” opciót (teljes képernyőnél)');
  return stream;
}

function sourceTitle(vt, surf) {
  const l = (vt.label || '').trim();
  if (!l || /^(screen|window|web-contents-media-stream):/i.test(l) || (!/\s/.test(l) && l.length > 16)) {
    return surf === 'window' ? 'Kiválasztott ablak' : surf === 'browser' ? 'Böngészőlap' : 'Teljes képernyő';
  }
  return l;
}

async function loadMonitors() {
  host.monitors = await api.monitors().catch(() => []);
  return host.monitors;
}

// melyik monitort rögzíti ez a sáv? (felbontás alapján, a kért sorrendet előnyben részesítve)
function matchMonitor(vt, want, taken) {
  const st = vt.getSettings(), caps = vt.getCapabilities ? vt.getCapabilities() : {};
  const w = (caps.width && caps.width.max) || st.width, h = (caps.height && caps.height.max) || st.height;
  const used = new Set(taken.filter(x => x.mon).map(x => x.mon.id));
  const same = m => m.rect.w === w && m.rect.h === h;
  if (want && same(want) && !used.has(want.id)) return want;
  return host.monitors.find(m => same(m) && !used.has(m.id))
    || (want && !used.has(want.id) ? want : null)
    || host.monitors.find(m => !used.has(m.id))
    || host.monitors.find(m => m.primary) || host.monitors[0] || null;
}

// Több monitornál mindegyiket előre rögzítjük → a váltás azonnali (replaceTrack, újratárgyalás nélkül)
async function captureAll() {
  const mons = await loadMonitors();
  const multi = S.multiMon && mons.length > 1;
  const order = multi ? [...mons].sort((a, b) => (b.primary - a.primary) || (a.rect.x - b.rect.x)) : [null];
  const srcs = [];
  let audio = null, stream = new MediaStream();
  for (let i = 0; i < order.length; i++) {
    const want = order[i];
    if (multi) toast(`Válaszd ki: ${i + 1}/${order.length}. képernyő – ${want.name} (${want.rect.w}×${want.rect.h})${want.primary ? ', fő monitor' : ''}`);
    let st;
    try { st = await startCapture(i === 0 && S.audio); }
    catch (e) { if (i === 0) throw e; break; }
    st.getTracks().forEach(t => stream.addTrack(t));
    const vt = st.getVideoTracks()[0];
    const at = st.getAudioTracks()[0];
    if (at && !audio) audio = at;
    const surf = vt.getSettings().displaySurface;
    if (surf === 'window' || surf === 'browser') {
      const m = /^window:(\d+):/.exec(vt.label || '');
      srcs.push({ kind: 'window', track: vt, hwnd: m ? +m[1] : null, mon: null, name: sourceTitle(vt, surf) });
      break; // ablak megosztásánál nincs monitorváltás
    }
    const mon = matchMonitor(vt, want, srcs);
    srcs.push({ kind: 'screen', track: vt, mon, name: mon ? mon.name : sourceTitle(vt, surf) });
  }
  return { srcs, audio, stream };
}

function srcForMon(id) {
  return host.srcs.find(x => x.mon && x.mon.id === id) || host.srcs.find(x => x.mon && x.mon.primary) || host.srcs[0];
}
function targetFor(src) {
  if (!src) return { kind: 'none' };
  if (src.kind === 'window' && src.hwnd) return { kind: 'window', hwnd: src.hwnd };
  if (src.mon) return { kind: 'rect', ...src.mon.rect };
  return { kind: 'none' };
}

function setSources(cap) {
  if (host.stream) host.stream.getTracks().forEach(t => { if (!cap || !cap.stream || !cap.stream.getTracks().includes(t)) t.stop(); });
  if (host.native && (!cap || !cap.native)) { api.native.stop().catch(() => {}); host.native = null; }
  host.srcs = cap ? cap.srcs : [];
  host.audio = cap ? cap.audio : null;
  host.stream = cap ? cap.stream : null;
  updatePreview();
  updateTrackRates();
  const n = host.srcs.filter(x => x.kind === 'screen').length;
  const first = host.srcs[0];
  $('#sourceSmall').textContent = !first ? 'Megosztott forrás' : first.kind === 'window' ? 'Megosztott ablak' : (host.native ? 'Natív rögzítés · ' : '') + (n > 1 ? 'Megosztott képernyők · követés mód' : 'Megosztott képernyő');
  $('#sourceName').textContent = !first ? 'Kattints a kiválasztáshoz' : n > 1 ? `${n} monitor (${host.srcs.map(x => x.name).join(', ')})` : first.name;
  $('#sourceThumb').classList.toggle('on', !!first);
  updateHostUI();
}

function updatePreview() {
  const src = srcForMon(host.cursorMon);
  const pv = $('#localPreview');
  const cur = pv.srcObject && pv.srcObject.getVideoTracks()[0];
  const nb = $('#nativeBadge');
  if (nb) {
    nb.classList.toggle('hidden', !host.native);
    if (host.native) nb.innerHTML = `<b>Natív motor</b><span>${(host.native.encoder || '').replace(/</g, '')}</span><span>${src && src.mon ? src.mon.name + ' · ' + src.mon.rect.w + '×' + src.mon.rect.h : ''}</span>`;
  }
  pv.classList.toggle('hidden', !!host.native);
  if (!src || !src.track) { pv.srcObject = null; return; }
  if (cur !== src.track) pv.srcObject = new MediaStream([src.track]);
}

const useNative = () => !!api.native && S.engine === 'native';

// natív rögzítés indítása: nincs rendszerválasztó, minden monitor azonnal elérhető
async function startNative() {
  const mons = await loadMonitors();
  const info = await api.native.start({ fps: +S.fps, bitrateKbps: Math.round(S.bitrate * 1000), maxHeight: S.res === 'native' ? 0 : +S.res, audio: !!S.audio, audioKbps: +S.audioBr });
  host.native = info;
  const ok = new Set(info.monitors || []);
  const srcs = mons.filter(m => ok.has(m.id)).map(m => ({ kind: 'screen', track: null, mon: m, name: m.name, native: true }));
  setSources({ srcs, audio: null, stream: null, native: true });
  if (S.audio && !info.audio) toast('A rendszerhang rögzítése nem sikerült, csak kép megy', 'bad');
  return info;
}

async function ensureCapture() {
  if (!host.srcs.length) {
    if (useNative()) {
      try { await startNative(); return null; }
      catch (e) { console.warn('natív motor', e); toast('A natív rögzítés nem indult el (' + e + '), böngészős módra váltok', 'bad'); }
    }
    setSources(await captureAll());
  }
  return host.stream;
}

async function recapture() {
  if (useNative()) {
    for (const [id, p] of host.peers) if (!p.native) hostDropPeer(id);
    if (!host.native) await startNative();
    return;
  }
  for (const [id, p] of host.peers) if (p.native) hostDropPeer(id);
  const cap = await captureAll();
  setSources(cap);
  for (const p of host.peers.values()) {
    p.src = null;
    peerShow(p, p.follow ? srcForMon(host.cursorMon) : srcForMon(-1));
    await p.audio.sender.replaceTrack(host.audio || null);
  }
}

function stopSharing() {
  [...host.peers.keys()].forEach(id => hostDropPeer(id));
  setSources(null);
  api.releaseAll();
}

/* ----- melyik monitort látja a néző (követés mód / kézi váltás) ----- */
// csak a ténylegesen nézett monitor(ok) rögzítése megy teljes FPS-sel, a többi 1 FPS-re lassul (sok CPU/GPU-t spórol)
async function updateTrackRates() {
  const used = new Set([...host.peers.values()].map(p => p.src && p.src.track).filter(Boolean));
  if (!used.size) { const s0 = srcForMon(host.cursorMon); if (s0 && s0.track) used.add(s0.track); }
  for (const src of host.srcs) {
    if (!src.track) continue;
    const want = used.has(src.track) ? 'full' : 'idle';
    if (src.rate === want) continue;
    src.rate = want;
    if (want === 'full') {
      // minimum FPS: álló képnél is folyamatosan jönnek képkockák, így a vevő puffere nem nő meg a szaggatott érkezéstől
      const c = captureConstraints();
      const withMin = { ...c, frameRate: { ...c.frameRate, min: Math.min(30, +S.fps) } };
      await src.track.applyConstraints(withMin).catch(() => src.track.applyConstraints(c)).catch(e => console.warn('applyConstraints', e));
    } else {
      await src.track.applyConstraints({ frameRate: { max: 1 } }).catch(e => console.warn('applyConstraints', e));
    }
  }
}

function peerShow(p, src) {
  if (!src || p.src === src) return;
  p.src = src;
  if (p.native) { if (src.mon) api.native.source(p.id, src.mon.id).catch(e => console.warn(e)); sendMons(p); return; }
  updateTrackRates();
  p.video.sender.replaceTrack(src.track).catch(e => console.warn(e));
  sendMons(p);
}
function sendMons(p) {
  if (!p.ctl || p.ctl.readyState !== 'open') return;
  const list = host.srcs.filter(x => x.mon).map(x => ({ id: x.mon.id, name: x.mon.name, w: x.mon.rect.w, h: x.mon.rect.h, primary: x.mon.primary }));
  p.ctl.send(JSON.stringify({ t: 'mons', list, active: p.src && p.src.mon ? p.src.mon.id : null, follow: p.follow }));
}

// a fő gép egerének és használatának figyelése
setInterval(async () => {
  if (!host.srcs.length) return;
  const st = await api.status().catch(() => null);
  if (!st) return;
  if (st.cursor != null && st.cursor !== host.cursorMon) {
    host.cursorMon = st.cursor;
    updatePreview();
    if (!host.peers.size) updateTrackRates();
    for (const p of host.peers.values()) if (p.follow) peerShow(p, srcForMon(st.cursor));
  }
  if (st.local_active !== host.busy) {
    host.busy = st.local_active;
    for (const p of host.peers.values()) if (p.ctl && p.ctl.readyState === 'open') p.ctl.send(JSON.stringify({ t: 'busy', on: host.busy }));
  }
}, 100);

function preferCodec(transceiver) {
  if (!RTCRtpSender.getCapabilities) return;
  const caps = RTCRtpSender.getCapabilities('video');
  if (!caps) return;
  const want = 'video/' + S.codec.toLowerCase();
  const codecs = [...caps.codecs];
  const first = codecs.filter(c => c.mimeType.toLowerCase() === want);
  if (!first.length) { toast(`A(z) ${S.codec} kodek nem érhető el, automatikus választás`); return; }
  const rest = codecs.filter(c => c.mimeType.toLowerCase() !== want);
  try { transceiver.setCodecPreferences([...first, ...rest]); } catch (e) { console.warn(e); }
}

async function applyEncoding(p) {
  if (p.native) { await api.native.config(Math.round(S.bitrate * 1000), +S.fps).catch(() => {}); return; }
  try {
    const vp = p.video.sender.getParameters();
    if (!vp.encodings || !vp.encodings.length) vp.encodings = [{}];
    Object.assign(vp.encodings[0], { maxBitrate: S.bitrate * 1e6, maxFramerate: +S.fps, priority: 'high', networkPriority: 'high', scaleResolutionDownBy: p.scale || 1 });
    vp.degradationPreference = PRESETS[S.preset].degradation;
    await p.video.sender.setParameters(vp);
  } catch (e) { console.warn('video setParameters', e); }
  try {
    const ap = p.audio.sender.getParameters();
    if (!ap.encodings || !ap.encodings.length) ap.encodings = [{}];
    Object.assign(ap.encodings[0], { maxBitrate: S.audioBr * 1000, priority: 'high', networkPriority: 'high' });
    await p.audio.sender.setParameters(ap);
  } catch (e) { console.warn('audio setParameters', e); }
}

/* ===== néző mikrofonja – fő gép oldal ===== */
async function micHostStatus() { try { return await api.micStatus(); } catch { return { device: null }; } }
async function sendMicDev(p) {
  const st = await micHostStatus();
  if (p.ctl && p.ctl.readyState === 'open') p.ctl.send(JSON.stringify({ t: 'micdev', ok: !!st.device, name: st.device || '' }));
}
async function onViewerMic(p, on) {
  const who = p.name || fmtId(p.id);
  if (!on) { toast(`${who} kikapcsolta a mikrofonját`); return; }
  const st = await micHostStatus();
  if (st.device) toast(`${who} mikrofonja élő – a programokban válaszd a „CABLE Output” mikrofont`, 'ok');
  else toast(`${who} bekapcsolta a mikrofonját, de nincs VB-CABLE telepítve (Beállítások → Mikrofon)`, 'bad');
  refreshMicHost();
}

function makeOnInput(p) {
  return e => {
    let ev; try { ev = JSON.parse(e.data); } catch { return; }
    if (!ev || typeof ev.t !== 'string') return;
    // monitorváltás nézéshez nem kell vezérlési engedély
    if (ev.t === 'mon') { p.follow = false; peerShow(p, srcForMon(ev.id)); sendMons(p); return; }
    if (ev.t === 'mic') { onViewerMic(p, !!ev.on); return; }
    if (ev.t === 'follow') { p.follow = true; const s0 = srcForMon(host.cursorMon); if (s0 === p.src) sendMons(p); else peerShow(p, s0); return; }
    if (!p.control) return;
    api.inputOn(ev, targetFor(p.src));
  };
}

// natív küldő: a kapcsolat a Rust oldalon él, az adatcsatornákat itt egy kis helyettesítő objektum képviseli
async function hostCreateNativePeer(viewerId, name, keep) {
  const src0 = keep && keep.src && host.srcs.includes(keep.src) ? keep.src : srcForMon(host.cursorMon);
  const chan = label => ({ label, readyState: 'connecting', onmessage: null, onopen: null, onclose: null, send(d) { if (this.readyState === 'open') api.native.send(viewerId, label, d).catch(() => {}); } });
  const ctl = chan('ctl'), mv = chan('mv');
  const p = { id: viewerId, native: true, ctl, mv, name, control: S.allowControl, src: src0, follow: true, last: null };
  if (keep) Object.assign(p, { control: keep.control, follow: keep.follow, rebuiltAt: keep.rebuiltAt, fresh: true, wasConnected: true });
  host.peers.set(viewerId, p);
  ctl.onmessage = mv.onmessage = makeOnInput(p);
  ctl.onopen = () => { sendPerm(p); sendMons(p); ctl.send(JSON.stringify({ t: 'busy', on: host.busy })); sendMicDev(p); };
  ctl.onclose = () => api.releaseAll();
  updateHostUI();
  await hostOfferNative(viewerId, false);
}

async function hostOfferNative(viewerId, restart) {
  const p = host.peers.get(viewerId);
  if (!p) return;
  const sdp = await api.native.offer(viewerId, iceServers, p.src && p.src.mon ? p.src.mon.id : 0, restart);
  signal.send({ type: 'signal', to: viewerId, data: { sdp: { type: 'offer', sdp }, opts: { bitrate: S.bitrate, audioBr: S.audioBr }, name: S.name, fresh: !!p.fresh } });
  p.fresh = false;
}

if (api.native) {
  const np = v => { const p = host.peers.get(v); return p && p.native ? p : null; };
  api.native.on('native-ice', ({ viewer, candidate }) => { if (np(viewer)) signal.send({ type: 'signal', to: viewer, data: { candidate } }); });
  api.native.on('native-dc-open', ({ viewer, label }) => { const p = np(viewer); if (!p || !p[label]) return; p[label].readyState = 'open'; p[label].onopen && p[label].onopen(); });
  api.native.on('native-dc-close', ({ viewer, label }) => { const p = np(viewer); if (!p || !p[label] || p[label].readyState !== 'open') return; p[label].readyState = 'closed'; p[label].onclose && p[label].onclose(); });
  api.native.on('native-dc', ({ viewer, label, data }) => { const p = np(viewer); if (p && p[label] && p[label].onmessage) p[label].onmessage({ data }); });
  api.native.on('native-state', ({ viewer, state }) => {
    const p = np(viewer);
    if (!p) return;
    if (state === 'connected' && !p.wasConnected) { p.wasConnected = true; toast(`${p.name || fmtId(viewer)} csatlakozott`, 'ok'); }
    if (state === 'failed') hostRebuild(viewer, 'failed');
  });
}

async function hostCreatePeer(viewerId, name, keep) {
  const stream = await ensureCapture();
  if (host.native) return hostCreateNativePeer(viewerId, name, keep);
  const src0 = keep && keep.src && host.srcs.includes(keep.src) ? keep.src : srcForMon(host.cursorMon);
  const pc = new RTCPeerConnection({ iceServers, bundlePolicy: 'max-bundle', rtcpMuxPolicy: 'require' });
  // külön streamben megy a kép és a hang: így a kép nem vár a hang pufferére (kisebb késleltetés)
  const video = pc.addTransceiver(src0.track, {
    direction: 'sendonly', streams: [new MediaStream()],
    sendEncodings: [{ maxBitrate: S.bitrate * 1e6, maxFramerate: +S.fps, priority: 'high', networkPriority: 'high' }],
  });
  const audio = pc.addTransceiver(host.audio || 'audio', {
    direction: 'sendonly', streams: [new MediaStream()],
    sendEncodings: [{ maxBitrate: S.audioBr * 1000, priority: 'high', networkPriority: 'high' }],
  });
  preferCodec(video);
  // vezérlő csatornák: kattintás/billentyű megbízhatóan és sorrendben, egérmozgás a lehető leggyorsabban (nem ismétel)
  const ctl = pc.createDataChannel('ctl', { ordered: true });
  const mv = pc.createDataChannel('mv', { ordered: false, maxRetransmits: 0 });
  // a néző mikrofonja: kis késleltetés, nem ismétel (a fő gép virtuális mikrofonjába megy)
  const micCh = pc.createDataChannel('mic', { ordered: false, maxRetransmits: 0 });
  micCh.binaryType = 'arraybuffer';
  micCh.onmessage = e => { if (e.data instanceof ArrayBuffer) api.micPacket(new Uint8Array(e.data)).catch(() => {}); };
  const p = { id: viewerId, pc, video, audio, ctl, mv, name, control: S.allowControl, src: src0, follow: true, pending: [], last: null };
  if (keep) Object.assign(p, { control: keep.control, follow: keep.follow, rebuiltAt: keep.rebuiltAt, fresh: true, wasConnected: true });
  host.peers.set(viewerId, p);
  updateTrackRates();
  const onInput = makeOnInput(p);
  ctl.onmessage = onInput;
  mv.onmessage = onInput;
  ctl.onopen = () => { sendPerm(p); sendMons(p); ctl.send(JSON.stringify({ t: 'busy', on: host.busy })); sendMicDev(p); };
  ctl.onclose = () => api.releaseAll();

  pc.onicecandidate = e => { if (e.candidate) signal.send({ type: 'signal', to: viewerId, data: { candidate: e.candidate.toJSON() } }); };
  pc.onconnectionstatechange = () => {
    const st = pc.connectionState;
    if (host.peers.get(viewerId) !== p) return;
    if (st === 'connected') { applyEncoding(p); if (!p.wasConnected) toast(`${name || fmtId(viewerId)} csatlakozott`, 'ok'); p.wasConnected = true; }
    if (st === 'failed') hostRebuild(viewerId, 'failed');
  };
  updateHostUI();
  await hostOffer(viewerId);
}

async function hostOffer(viewerId, iceRestart = false) {
  const p = host.peers.get(viewerId);
  if (!p) return;
  const offer = await p.pc.createOffer({ iceRestart });
  offer.sdp = mungeSdp(offer.sdp, S);
  await p.pc.setLocalDescription(offer);
  signal.send({ type: 'signal', to: viewerId, data: { sdp: p.pc.localDescription.toJSON(), opts: { bitrate: S.bitrate, audioBr: S.audioBr }, name: S.name, fresh: !!p.fresh } });
  p.fresh = false;
}

// automatikus újracsatlakozás: a régi kapcsolatot eldobjuk és teljesen újat építünk
// (az ICE restart a natív motorban egy már "failed" kapcsolatot nem tud feléleszteni)
async function hostRebuild(viewerId, why) {
  const old = host.peers.get(viewerId);
  if (!old || old.rebuilding || Date.now() - (old.rebuiltAt || 0) < 5000) return;
  old.rebuilding = true;
  console.warn('újracsatlakozás', viewerId, why);
  if (old.native) await api.native.close(viewerId).catch(() => {}); else try { old.pc.close(); } catch {}
  if (host.peers.get(viewerId) !== old) return; // közben lecsatlakozott
  host.peers.delete(viewerId);
  try {
    await hostCreatePeer(viewerId, old.name, { control: old.control, src: old.src, follow: old.follow, rebuiltAt: Date.now() });
  } catch (e) { console.warn('újracsatlakozás sikertelen', e); hostDropPeer(viewerId, true); }
}

function hostDropPeer(viewerId, notify = true) {
  const p = host.peers.get(viewerId);
  if (!p) return;
  if (notify) signal.send({ type: 'hangup', to: viewerId });
  if (p.native) api.native.close(viewerId).catch(() => {}); else p.pc.close();
  host.peers.delete(viewerId);
  updateTrackRates();
  api.releaseAll();
  toast(`${p.name || fmtId(viewerId)} lecsatlakozott`);
  updateHostUI();
}

function sendPerm(p) {
  if (p.ctl && p.ctl.readyState === 'open') p.ctl.send(JSON.stringify({ t: 'perm', on: !!p.control }));
}

function updateHostUI() {
  const live = host.peers.size > 0;
  $('#liveBadge').classList.toggle('hidden', !live);
  $('#hostLive').classList.toggle('hidden', !live && !host.srcs.length);
  $('#viewerCount').textContent = host.peers.size;
}

// bejövő kérések
signal.on('incoming', msg => { host.queue.push(msg); if (host.queue.length === 1) showIncoming(); });
function showIncoming() {
  const msg = host.queue[0];
  if (!msg) return;
  const name = msg.name || 'Ismeretlen';
  $('#inName').textContent = name;
  $('#inAvatar').textContent = name.trim()[0]?.toUpperCase() || '?';
  $('#inId').textContent = fmtId(msg.from);
  $('#inAudio').classList.toggle('hidden', !S.audio);
  $('#inCtl').classList.toggle('hidden', !S.allowControl);
  openModal($('#incomingModal'));
  api.attention();
}
function nextIncoming() { host.queue.shift(); closeModal($('#incomingModal')); if (host.queue.length) setTimeout(showIncoming, 350); }
$('#acceptBtn').onclick = async () => {
  const msg = host.queue[0];
  nextIncoming();
  if (!msg) return;
  try { await ensureCapture(); }
  catch (e) { toast('A megosztás megszakítva: nem lett forrás kiválasztva', 'bad'); signal.send({ type: 'reject', to: msg.from }); return; }
  signal.send({ type: 'accept', to: msg.from });
  try { await hostCreatePeer(msg.from, msg.name); }
  catch (e) { console.error(e); toast('Nem sikerült a kapcsolat felépítése: ' + e.message, 'bad'); signal.send({ type: 'hangup', to: msg.from }); hostDropPeer(msg.from, false); }
};
$('#rejectBtn').onclick = () => { const msg = host.queue[0]; if (msg) signal.send({ type: 'reject', to: msg.from }); nextIncoming(); };
$('#stopShare').onclick = stopSharing;

/* ================= NÉZŐ oldal ================= */
const view = { target: null, pc: null, pending: [], timer: null, statsT: null, last: null, name: '', ctl: null, mv: null, perm: false, control: false, mons: null, busy: false };
const viewerEl = $('#viewer'), rv = $('#remoteVideo'), ra = $('#remoteAudio');

function showViewer(title, sub) {
  viewerEl.classList.remove('hidden');
  $('#viewerWait').classList.remove('fade');
  $('#waitTitle').textContent = title;
  $('#waitSub').textContent = sub;
  FX.pause(true);
}

function connectTo(raw) {
  const id = String(raw).replace(/\D/g, '');
  if (id.length !== 9) { shakeInput(); toast('Az azonosító 9 számjegyből áll', 'bad'); return; }
  if (id === myId) { shakeInput(); toast('Ez a saját azonosítód 🙂', 'bad'); return; }
  if (!signal.online) { toast('Nincs kapcsolat a jelzőszerverrel. Ellenőrizd a beállításokban a címet.', 'bad'); return; }
  view.target = id; view.name = '';
  $('#peerLabel').textContent = fmtId(id);
  showViewer('Kapcsolódás…', 'Várakozás, hogy a partner elfogadja a kérést');
  signal.send({ type: 'connect', to: id });
  clearTimeout(view.timer);
  view.timer = setTimeout(() => { if (!view.pc) { leaveViewer(true); toast('A partner nem válaszolt időben', 'bad'); } }, 60000);
}

function shakeInput() { const w = $('.id-input-wrap'); w.classList.remove('shake'); void w.offsetWidth; w.classList.add('shake'); }

function leaveViewer(notify) {
  if (notify && view.target) signal.send({ type: 'hangup', to: view.target });
  clearTimeout(view.timer); clearInterval(view.statsT); clearInterval(view.wdT); view.badSince = 0;
  setControl(false);
  if (view.pc) view.pc.close();
  stopMic(false); view.micCh = null; view.micHost = null; $('#vbMicMenu').classList.add('hidden');
  view.pc = null; view.target = null; view.pending = []; view.last = null; view.ctl = view.mv = null; view.perm = false; view.mons = null; view.busy = false; renderMons();
  updateCtlBtn();
  rv.srcObject = null; ra.srcObject = null;
  viewerEl.classList.add('hidden');
  $('#statsPanel').classList.add('hidden'); $('#vbStats').classList.remove('on');
  setFullscreen(false);
  FX.pause(false);
}

signal.on('error', msg => {
  if (msg.code === 'offline' && msg.to === view.target) { leaveViewer(false); toast('A partner nem elérhető (offline vagy hibás azonosító)', 'bad'); }
});
signal.on('reject', msg => { if (msg.from === view.target) { leaveViewer(false); toast('A partner elutasította a kapcsolódást', 'bad'); } });
signal.on('accept', msg => {
  if (msg.from !== view.target) return;
  view.name = msg.name || '';
  $('#peerLabel').textContent = view.name || fmtId(msg.from);
  $('#waitTitle').textContent = 'Elfogadva!';
  $('#waitSub').textContent = 'Közvetlen kapcsolat kiépítése…';
  addRecent(msg.from, view.name);
});
signal.on('hangup', msg => {
  if (msg.from === view.target) { leaveViewer(false); toast('A partner befejezte a megosztást'); }
  if (host.peers.has(msg.from)) hostDropPeer(msg.from, false);
});

signal.on('signal', async msg => {
  const d = msg.data || {};
  // host oldal: válasz és jelöltek a nézőtől
  const hp = host.peers.get(msg.from);
  if (hp && d.reconnect) { hostRebuild(msg.from, 'viewer'); return; }
  if (hp && hp.native) {
    if (d.sdp) await api.native.answer(msg.from, d.sdp.sdp).catch(e => console.warn('natív válasz', e));
    else if (d.candidate) api.native.candidate(msg.from, d.candidate).catch(() => {});
    return;
  }
  if (hp) {
    if (d.sdp) { await hp.pc.setRemoteDescription(d.sdp); for (const c of hp.pending.splice(0)) await hp.pc.addIceCandidate(c).catch(() => {}); }
    else if (d.candidate) { if (hp.pc.remoteDescription) hp.pc.addIceCandidate(d.candidate).catch(() => {}); else hp.pending.push(d.candidate); }
    return;
  }
  // néző oldal
  if (msg.from !== view.target) return;
  if (d.sdp && d.sdp.type === 'offer') {
    if (d.fresh && view.pc) resetViewerPc();
    if (!view.pc) createViewerPc(msg.from);
    const pc = view.pc;
    await pc.setRemoteDescription(d.sdp);
    for (const c of view.pending.splice(0)) await pc.addIceCandidate(c).catch(() => {});
    const ans = await pc.createAnswer();
    ans.sdp = mungeSdp(ans.sdp, d.opts || S);
    await pc.setLocalDescription(ans);
    signal.send({ type: 'signal', to: msg.from, data: { sdp: pc.localDescription.toJSON() } });
  } else if (d.candidate) {
    if (view.pc && view.pc.remoteDescription) view.pc.addIceCandidate(d.candidate).catch(() => {});
    else view.pending.push(d.candidate);
  }
});

// a régi kapcsolat eldobása (a néző képernyője, a mikrofon és a vezérlés állapota marad)
function resetViewerPc() {
  const old = view.pc;
  view.pc = null; view.pending = []; view.ctl = view.mv = view.micCh = null;
  if (old) { old.onconnectionstatechange = null; old.ondatachannel = null; try { old.close(); } catch {} }
}

// ha a kapcsolat megszakad és magától nem áll helyre, új kapcsolatot kérünk a fő géptől
function viewerWatchdog() {
  clearInterval(view.wdT);
  view.wdT = setInterval(() => {
    const pc = view.pc;
    if (!view.target) { clearInterval(view.wdT); return; }
    const st = pc ? pc.connectionState : 'none';
    if (st === 'connected') { view.badSince = 0; return; }
    if (st === 'new' || st === 'connecting') { if (!view.badSince) view.badSince = Date.now(); if (Date.now() - view.badSince < 15000) return; }
    if (!view.badSince) view.badSince = Date.now();
    const bad = Date.now() - view.badSince;
    // disconnected: 4 mp türelem (gyakran magától helyreáll), failed / beragadt: azonnal
    if ((st === 'disconnected' && bad > 4000) || st === 'failed' || st === 'closed' || st === 'none' || bad > 15000) {
      if (Date.now() - (view.askedAt || 0) > 8000 && signal.online) {
        view.askedAt = Date.now();
        signal.send({ type: 'signal', to: view.target, data: { reconnect: true } });
      }
    }
  }, 1000);
}

function createViewerPc(hostId) {
  const pc = new RTCPeerConnection({ iceServers, bundlePolicy: 'max-bundle', rtcpMuxPolicy: 'require' });
  view.pc = pc;
  const vs = new MediaStream(), as = new MediaStream();
  rv.srcObject = vs;
  ra.srcObject = as;
  pc.ontrack = e => {
    // nulla késleltetésű lejátszás: a jitter puffert a minimumra húzzuk
    try { e.receiver.jitterBufferTarget = 0; } catch {}
    try { e.receiver.playoutDelayHint = 0; } catch {}
    // kép és hang külön elemen: a kép azonnal kirajzolódik, nem várja a hangot
    if (e.track.kind === 'video') { vs.addTrack(e.track); rv.play().catch(() => {}); }
    else { as.addTrack(e.track); ra.play().catch(() => {}); }
  };
  pc.ondatachannel = e => {
    const ch = e.channel;
    if (ch.label === 'mv') view.mv = ch;
    if (ch.label === 'mic') {
      view.micCh = ch; ch.binaryType = 'arraybuffer';
      ch.onclose = () => { if (view.micCh === ch) view.micCh = null; }; // a mikrofon fut tovább, új kapcsolatnál folytatódik
    }
    if (ch.label === 'ctl') {
      view.ctl = ch;
      ch.onmessage = m => {
        let msg; try { msg = JSON.parse(m.data); } catch { return; }
        if (msg.t === 'perm') {
          const was = view.perm;
          view.perm = !!msg.on;
          if (!view.perm) setControl(false);
          else if (!was) { toast('A partner engedélyezte a távvezérlést – kapcsold be a „Vezérlés” gombbal', 'ok'); }
          updateCtlBtn();
        } else if (msg.t === 'mons') {
          view.mons = msg; renderMons();
        } else if (msg.t === 'hstats') {
          view.hstats = msg;
        } else if (msg.t === 'busy') {
          view.busy = !!msg.on; updateCtlBtn();
        } else if (msg.t === 'micdev') {
          view.micHost = { ok: !!msg.ok, name: msg.name || '' }; updateMicBtn();
          if (mic.on) ctlSendAny({ t: 'mic', on: true });
        }
      };
    }
  };
  pc.onicecandidate = e => { if (e.candidate) signal.send({ type: 'signal', to: hostId, data: { candidate: e.candidate.toJSON() } }); };
  pc.onconnectionstatechange = () => {
    const st = pc.connectionState;
    if (view.pc !== pc) return;
    if (st === 'connected') {
      clearTimeout(view.timer); startViewerStats(); viewerWatchdog();
      // helyreállt kapcsolat: a „megszakadt” felirat eltűnik (a videó nem küld újra 'playing' eseményt)
      if (rv.videoWidth) $('#viewerWait').classList.add('fade');
      $('#waitTitle').textContent = 'Kapcsolódás…';
    }
    if (st === 'disconnected' || st === 'failed') {
      $('#viewerWait').classList.remove('fade');
      $('#waitTitle').textContent = 'Kapcsolat megszakadt';
      $('#waitSub').textContent = 'Újrakapcsolódás…';
    }
  };
  rv.onplaying = () => $('#viewerWait').classList.add('fade');
}

rv.addEventListener('resize', () => { if (rv.videoWidth) $('#viewerWait').classList.add('fade'); });

/* ================= távvezérlés (néző oldal) ================= */
function renderMons() {
  const box = $('#vbMons'), m = view.mons;
  if (!m || m.list.length < 2) { box.classList.add('hidden'); return; }
  box.classList.remove('hidden');
  box.innerHTML = '';
  const fb = document.createElement('button');
  fb.className = 'vb-btn mon-btn follow' + (m.follow ? ' on' : '');
  fb.title = 'Követés: azt a monitort mutatja, amelyiken a fő gép egere van';
  fb.innerHTML = '<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="3"/><path d="M12 2v4M12 18v4M2 12h4M18 12h4"/><circle cx="12" cy="12" r="8"/></svg>';
  fb.onclick = () => ctlSendAny({ t: 'follow' });
  box.appendChild(fb);
  m.list.forEach((mon, i) => {
    const b = document.createElement('button');
    b.className = 'vb-btn mon-btn' + (mon.id === m.active ? (m.follow ? ' cur' : ' on') : '');
    b.title = `${mon.name} · ${mon.w}×${mon.h}${mon.primary ? ' (fő monitor)' : ''}`;
    b.textContent = i + 1;
    b.onclick = () => ctlSendAny({ t: 'mon', id: mon.id });
    box.appendChild(b);
  });
}
function ctlSendAny(ev) { if (view.ctl && view.ctl.readyState === 'open') view.ctl.send(JSON.stringify(ev)); }

function updateCtlBtn() {
  const b = $('#vbCtl');
  b.classList.toggle('on', view.control);
  b.classList.toggle('busy', view.control && view.busy);
  $('#vbBusy').classList.toggle('hidden', !(view.control && view.busy));
  b.classList.toggle('denied', !view.perm);
  b.title = view.perm ? 'Távvezérlés be/ki (Ctrl+Alt+Q)' : 'A partner nem engedélyezte a távvezérlést';
  $('#vbWin').classList.toggle('hidden', !view.control);
}
function ctlSend(ev, fast) {
  const ch = fast && view.mv && view.mv.readyState === 'open' ? view.mv : view.ctl;
  if (!view.control || !ch || ch.readyState !== 'open') return;
  ch.send(JSON.stringify(ev));
}
function setControl(on) {
  on = !!on && view.perm;
  if (view.control === on) return;
  if (!on) ctlSend({ t: 'rel' });
  view.control = on;
  viewerEl.classList.toggle('controlling', on);
  updateCtlBtn();
  if (on) { rv.focus(); toast('Távvezérlés bekapcsolva · kilépés: Ctrl+Alt+Q', 'ok'); }
}
$('#vbCtl').onclick = () => { if (!view.perm) { toast('A partner nem engedélyezte a távvezérlést', 'bad'); return; } setControl(!view.control); };
$('#vbWin').onclick = () => { ctlSend({ t: 'k', c: 'MetaLeft', d: true }); ctlSend({ t: 'k', c: 'MetaLeft', d: false }); };

// a videón belüli normalizált pozíció (figyelembe veszi a fekete sávokat / kitöltést)
function videoPoint(e) {
  const r = rv.getBoundingClientRect(), vw = rv.videoWidth, vh = rv.videoHeight;
  if (!vw || !vh) return null;
  const sc = rv.classList.contains('cover') ? Math.max(r.width / vw, r.height / vh) : Math.min(r.width / vw, r.height / vh);
  const w = vw * sc, h = vh * sc, ox = r.left + (r.width - w) / 2, oy = r.top + (r.height - h) / 2;
  const x = (e.clientX - ox) / w, y = (e.clientY - oy) / h;
  return { x: Math.min(1, Math.max(0, x)), y: Math.min(1, Math.max(0, y)), inside: x >= 0 && x <= 1 && y >= 0 && y <= 1 };
}
let lastMove = '';
rv.tabIndex = 0;
rv.addEventListener('pointermove', e => {
  if (!view.control) return;
  const evs = e.getCoalescedEvents ? e.getCoalescedEvents() : [];
  const src = evs.length ? evs[evs.length - 1] : e;
  const p = videoPoint(src);
  if (!p) return;
  const key = p.x.toFixed(5) + p.y.toFixed(5);
  if (key === lastMove) return;
  lastMove = key;
  ctlSend({ t: 'm', x: p.x, y: p.y }, true);
});
rv.addEventListener('pointerdown', e => {
  if (!view.control) return;
  e.preventDefault();
  rv.setPointerCapture(e.pointerId);
  const p = videoPoint(e);
  if (p) ctlSend({ t: 'm', x: p.x, y: p.y });
  ctlSend({ t: 'd', b: e.button });
});
rv.addEventListener('pointerup', e => { if (view.control) { e.preventDefault(); ctlSend({ t: 'u', b: e.button }); } });
rv.addEventListener('contextmenu', e => { if (view.control) e.preventDefault(); });
rv.addEventListener('auxclick', e => { if (view.control) e.preventDefault(); });
rv.addEventListener('wheel', e => {
  if (!view.control) return;
  e.preventDefault();
  const k = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 800 : 1.2;
  const dy = Math.round(-e.deltaY * k), dx = Math.round(e.deltaX * k);
  if (dx || dy) ctlSend({ t: 'w', dx, dy });
}, { passive: false });

function controlKey(e, down) {
  if (viewerEl.classList.contains('hidden') || !view.control) return false;
  if (down && e.ctrlKey && e.altKey && e.code === 'KeyQ') { e.preventDefault(); setControl(false); return true; }
  e.preventDefault();
  e.stopPropagation();
  ctlSend({ t: 'k', c: e.code, d: down });
  return true;
}
addEventListener('keydown', e => controlKey(e, true), true);
addEventListener('keyup', e => controlKey(e, false), true);
addEventListener('blur', () => { if (view.control) ctlSend({ t: 'rel' }); });

/* ================= statisztika ================= */
async function readStats(pc, kind, prevRef) {
  const r = await pc.getStats();
  const out = {};
  let rtp, pair, local, codec, msrc;
  r.forEach(s => {
    if (s.type === kind && s.kind === 'video') rtp = s;
    if (s.type === 'media-source' && s.kind === 'video') msrc = s;
    if (s.type === 'candidate-pair' && s.nominated && s.state === 'succeeded') pair = s;
  });
  if (!pair) r.forEach(s => { if (s.type === 'transport' && s.selectedCandidatePairId) pair = r.get(s.selectedCandidatePairId); });
  if (pair) local = r.get(pair.localCandidateId);
  if (rtp && rtp.codecId) codec = r.get(rtp.codecId);
  if (!rtp) return null;
  const prev = prevRef.last;
  const bytes = kind === 'inbound-rtp' ? rtp.bytesReceived : rtp.bytesSent;
  if (prev) out.bitrate = ((bytes - prev.bytes) * 8) / ((rtp.timestamp - prev.ts) / 1000);
  out.fps = rtp.framesPerSecond || 0;
  out.res = rtp.frameWidth ? `${rtp.frameWidth}×${rtp.frameHeight}` : '—';
  out.codec = codec ? codec.mimeType.split('/')[1] : '—';
  out.rtt = pair && pair.currentRoundTripTime != null ? Math.round(pair.currentRoundTripTime * 1000) : null;
  out.route = local ? (local.candidateType === 'relay' ? 'TURN relé' : local.candidateType === 'host' ? 'Helyi hálózat' : 'Közvetlen P2P') : '—';
  if (kind === 'inbound-rtp') {
    const jb = prev && rtp.jitterBufferEmittedCount > prev.jbe ? ((rtp.jitterBufferDelay - prev.jbd) / (rtp.jitterBufferEmittedCount - prev.jbe)) * 1000 : 0;
    const dec = prev && rtp.framesDecoded > prev.fd ? ((rtp.totalDecodeTime - prev.td) / (rtp.framesDecoded - prev.fd)) * 1000 : 0;
    out.jb = Math.round(jb); out.dec = Math.round(dec);
    const lost = rtp.packetsLost || 0, recv = rtp.packetsReceived || 0;
    out.loss = recv ? ((lost / (lost + recv)) * 100).toFixed(2) + '%' : '0%';
    out.latency = out.rtt != null ? Math.round(out.rtt / 2 + out.jb + out.dec + 16) : null;
    out.decoder = rtp.decoderImplementation || '';
    prevRef.last = { bytes, ts: rtp.timestamp, jbd: rtp.jitterBufferDelay, jbe: rtp.jitterBufferEmittedCount, fd: rtp.framesDecoded, td: rtp.totalDecodeTime };
  } else {
    out.limit = rtp.qualityLimitationReason || 'none';
    out.encoder = rtp.encoderImplementation || '';
    out.capFps = msrc && msrc.framesPerSecond != null ? Math.round(msrc.framesPerSecond) : null;
    prevRef.last = { bytes, ts: rtp.timestamp };
  }
  return out;
}

function latClass(ms) { return ms == null ? '' : ms < 80 ? 'lat-good' : ms < 160 ? 'lat-mid' : 'lat-bad'; }
const hwLabel = impl => /hardveres|MediaFoundation|D3D|NVENC|NVIDIA|QSV|Quick Sync|AMF|AMD|MFT|VAAPI|VideoToolbox|External/i.test(impl) ? 'hardveres' : impl ? 'szoftveres' : '—';

function startViewerStats() {
  clearInterval(view.statsT);
  view.statsT = setInterval(async () => {
    if (!view.pc) return;
    // a jitter puffer célt folyamatosan nullán tartjuk (újratárgyalás után a böngésző visszaállíthatja)
    for (const r of view.pc.getReceivers()) {
      try { if (r.jitterBufferTarget !== 0) r.jitterBufferTarget = 0; } catch {}
      try { r.playoutDelayHint = 0; } catch {}
    }
    const s = await readStats(view.pc, 'inbound-rtp', view).catch(() => null);
    if (!s) return;
    const lat = s.latency != null ? `${s.latency} ms` : '—';
    $('#peerLabel').innerHTML = '';
    $('#peerLabel').append(view.name || fmtId(view.target), ' ');
    const l = document.createElement('small'); l.className = latClass(s.latency); l.textContent = '· ' + lat; $('#peerLabel').append(l);
    const rows = [
      ['Becsült késleltetés', `<b class="${latClass(s.latency)}">${lat}</b>`],
      ['Felbontás', s.res], ['FPS', Math.round(s.fps)], ['Bitráta', s.bitrate ? fmtBits(s.bitrate) : '—'],
      ['Kodek', s.codec + ` (${hwLabel(s.decoder)})`], ['Ping (RTT)', s.rtt != null ? s.rtt + ' ms' : '—'],
      ['Jitter puffer', s.jb + ' ms'], ['Dekódolás', s.dec + ' ms'], ['Csomagvesztés', s.loss], ['Útvonal', s.route],
    ];
    const h = view.hstats;
    if (h) rows.push(['Fő gép kódoló', `${h.enc}${h.encName ? ' · ' + h.encName.replace(/\s*\(.*\)/, '').slice(0, 24) : ''}`], ['Fő gép FPS (rögzítés / küldés)', `${h.capFps ?? '—'} / ${h.fps}`], ['Fő gép korlát', LIMITS[h.limit] || h.limit]);
    $('#statsPanel').innerHTML = rows.map(([k, v]) => `<span>${k}</span>${String(v).startsWith('<b') ? v : `<b>${v}</b>`}`).join('');
  }, 1000);
}

const LIMITS = { none: 'nincs', bandwidth: 'sávszélesség', cpu: 'processzor', other: 'egyéb' };
setInterval(async () => {
  let firstStats = null;
  for (const p of host.peers.values()) {
    const s = p.native ? await api.native.stats(p.id).then(x => ({ ...x, codec: 'H264' })).catch(() => null) : await readStats(p.pc, 'outbound-rtp', p).catch(() => null);
    if (!s) continue;
    if (!firstStats) firstStats = s;
    // ha a kódoló nem bírja (processzor-korlát), automatikusan csökkentjük a felbontást, hogy az FPS megmaradjon
    p.cpuHits = s.limit === 'cpu' && !p.native ? (p.cpuHits || 0) + 1 : 0;
    if (p.cpuHits >= 3 && (p.scale || 1) < 3 && S.preset !== 'quality') {
      p.cpuHits = 0;
      p.scale = Math.min(3, (p.scale || 1) * 1.5);
      applyEncoding(p);
      toast(`A gép nem bírja a teljes felbontást – csökkentve (1/${p.scale.toFixed(1)}) a folyamatos FPS-ért`);
    }
    if (p.ctl && p.ctl.readyState === 'open') p.ctl.send(JSON.stringify({ t: 'hstats', enc: hwLabel(s.encoder), encName: s.encoder || '', limit: s.limit, fps: Math.round(s.fps), capFps: s.capFps, res: s.res }));
  }
  const s = firstStats;
  if (!s) return;
  const limits = LIMITS;
  $('#hostStats').innerHTML = [
    ['Felbontás', s.res], ['FPS', (s.capFps != null ? s.capFps + ' / ' : '') + Math.round(s.fps)], ['Bitráta', s.bitrate ? fmtBits(s.bitrate) : '—'], ['Ping', s.rtt != null ? s.rtt + ' ms' : '—'],
    ['Kodek', s.codec], ['Kódoló', hwLabel(s.encoder)], ['Korlát', limits[s.limit] || s.limit], ['Útvonal', s.route],
  ].map(([k, v]) => `<div class="stat"><small>${k}</small><b>${v}</b></div>`).join('');
}, 1000);

/* ================= néző vezérlők ================= */
let idleT;
viewerEl.addEventListener('mousemove', () => {
  viewerEl.classList.remove('idle');
  clearTimeout(idleT);
  idleT = setTimeout(() => viewerEl.classList.add('idle'), 2600);
});
$('#vbHang').onclick = () => leaveViewer(true);
$('#cancelConnect').onclick = () => leaveViewer(true);
$('#vbStats').onclick = () => { $('#statsPanel').classList.toggle('hidden'); $('#vbStats').classList.toggle('on'); };
$('#vbFit').onclick = () => { rv.classList.toggle('cover'); $('#vbFit').classList.toggle('on'); };
$('#vbMute').onclick = () => { ra.muted = !ra.muted; $('#vbMute').classList.toggle('muted', ra.muted); };
$('#vbVol').oninput = e => { ra.volume = +e.target.value; ra.muted = ra.volume === 0; $('#vbMute').classList.toggle('muted', ra.muted); };

/* ===== néző mikrofonja – néző oldal =====
   a hang 48 kHz mono, 10 ms-os Opus csomagokban megy a 'mic' adatcsatornán (nem ismétel, nem vár) */
const mic = { on: false, busy: false, stream: null, ac: null, node: null, src: null, enc: null, seq: 0, ts: 0, mode: '', lvlT: 0 };
// 10 ms-os darabok: AudioWorklet (mic-worklet.js), ha nem tölthető be, ScriptProcessor
async function micTap(ac, src, onFrame) {
  try {
    await ac.audioWorklet.addModule('mic-worklet.js');
    const node = new AudioWorkletNode(ac, 'gs-mic', { numberOfInputs: 1, numberOfOutputs: 0, channelCount: 1, channelCountMode: 'explicit' });
    node.port.onmessage = e => onFrame(e.data);
    src.connect(node);
    return node;
  } catch (e) { console.warn('mic worklet', e); }
  const node = ac.createScriptProcessor(256, 1, 1);
  let b = new Float32Array(480), n = 0;
  node.onaudioprocess = e => {
    const c = e.inputBuffer.getChannelData(0);
    for (let k = 0; k < c.length; k++) { b[n++] = c[k]; if (n === 480) { onFrame(b); b = new Float32Array(480); n = 0; } }
  };
  const mute = ac.createGain(); mute.gain.value = 0;
  src.connect(node); node.connect(mute); mute.connect(ac.destination);
  return node;
}

async function listMics(unlock) {
  if (!navigator.mediaDevices || !navigator.mediaDevices.enumerateDevices) return [];
  let d = (await navigator.mediaDevices.enumerateDevices()).filter(x => x.kind === 'audioinput');
  // a nevek csak engedély után láthatók
  if (unlock && d.length && !d.some(x => x.label)) {
    try { const s = await navigator.mediaDevices.getUserMedia({ audio: true }); s.getTracks().forEach(t => t.stop()); } catch {}
    d = (await navigator.mediaDevices.enumerateDevices()).filter(x => x.kind === 'audioinput');
  }
  return d.filter(x => x.deviceId !== 'communications');
}
const micLabel = (d, i) => d.deviceId === 'default' ? (d.label || 'Alapértelmezett') : (d.label || `Mikrofon ${i + 1}`);

function sendMicPkt(kind, bytes) {
  const ch = view.micCh;
  if (!ch || ch.readyState !== 'open' || ch.bufferedAmount > 8000) return; // torlódáskor inkább eldobjuk, mint késleltetünk
  const b = new Uint8Array(3 + bytes.byteLength);
  b[0] = kind; b[1] = mic.seq & 255; b[2] = (mic.seq >> 8) & 255; mic.seq = (mic.seq + 1) & 65535;
  b.set(bytes, 3);
  ch.send(b);
}

async function startMic() {
  if (mic.on || mic.busy) return;
  if (!view.micCh || view.micCh.readyState !== 'open') { toast('A partner GlassShare verziója még nem fogad mikrofont – frissítsen 3.1.0-ra', 'bad'); return; }
  mic.busy = true;
  try {
    const base = { channelCount: 1, sampleRate: 48000, echoCancellation: true, noiseSuppression: true, autoGainControl: true };
    let stream;
    try { stream = await navigator.mediaDevices.getUserMedia({ audio: S.micId ? { ...base, deviceId: { exact: S.micId } } : base }); }
    catch (e) {
      if (!S.micId || e.name === 'NotAllowedError') throw e;
      // a mentett eszköz már nincs meg → alapértelmezett
      stream = await navigator.mediaDevices.getUserMedia({ audio: base });
      toast('A kiválasztott mikrofon nem elérhető, az alapértelmezettet használom', 'bad');
    }
    const ac = new AudioContext({ sampleRate: 48000, latencyHint: 'interactive' });
    const src = ac.createMediaStreamSource(stream);
    let enc = null;
    if ('AudioEncoder' in window) {
      const cfg = { codec: 'opus', sampleRate: 48000, numberOfChannels: 1, bitrate: 64000, opus: { frameDuration: 10000, complexity: 8 } };
      try {
        if ((await AudioEncoder.isConfigSupported(cfg)).supported) {
          enc = new AudioEncoder({
            output: ch => { const a = new Uint8Array(ch.byteLength); ch.copyTo(a); sendMicPkt(1, a); },
            error: e => { console.warn('opus kódoló', e); mic.enc = null; mic.mode = 'pcm'; },
          });
          enc.configure(cfg);
        }
      } catch (e) { console.warn('opus', e); enc = null; }
    }
    Object.assign(mic, { on: true, stream, ac, src, enc, ts: 0, mode: enc ? 'opus' : 'pcm' });
    let peak = 0;
    mic.node = await micTap(ac, src, f => {
      if (!mic.on) return;
      for (let i = 0; i < f.length; i += 8) { const v = Math.abs(f[i]); if (v > peak) peak = v; }
      if (mic.enc && mic.enc.state === 'configured') {
        mic.enc.encode(new AudioData({ format: 'f32-planar', sampleRate: 48000, numberOfFrames: f.length, numberOfChannels: 1, timestamp: mic.ts, data: f }));
      } else {
        const pcm = new Int16Array(f.length);
        for (let i = 0; i < f.length; i++) pcm[i] = Math.max(-1, Math.min(1, f[i])) * 32767;
        sendMicPkt(2, new Uint8Array(pcm.buffer));
      }
      mic.ts += 10000;
    });
    if (ac.state === 'suspended') ac.resume().catch(() => {});
    stream.getAudioTracks()[0].onended = () => { stopMic(true); toast('A mikrofon leállt (eszköz eltávolítva?)', 'bad'); };
    mic.lvlT = setInterval(() => { $('#vbMic').classList.toggle('speaking', peak > 0.06); peak = 0; }, 150);
    ctlSendAny({ t: 'mic', on: true });
    if (view.micHost && !view.micHost.ok) toast('A fő gépen nincs VB-CABLE telepítve, ott nem jelenik meg mikrofonként', 'bad');
    else toast(`Mikrofon bekapcsolva: ${stream.getAudioTracks()[0].label || 'alapértelmezett'}`, 'ok');
  } catch (e) {
    console.warn('mikrofon', e);
    toast(e && e.name === 'NotAllowedError' ? 'A mikrofon használata nincs engedélyezve' : 'A mikrofon nem indítható: ' + (e && e.message || e), 'bad');
    stopMic(false);
  } finally { mic.busy = false; updateMicBtn(); }
}

function stopMic(notify) {
  const was = mic.on;
  clearInterval(mic.lvlT);
  try { mic.enc && mic.enc.state !== 'closed' && mic.enc.close(); } catch {}
  try { mic.src && mic.src.disconnect(); } catch {}
  if (mic.node) { if (mic.node.port) mic.node.port.onmessage = null; mic.node.onaudioprocess = null; try { mic.node.disconnect(); } catch {} }
  if (mic.stream) mic.stream.getTracks().forEach(t => { t.onended = null; t.stop(); });
  if (mic.ac) mic.ac.close().catch(() => {});
  Object.assign(mic, { on: false, stream: null, ac: null, node: null, src: null, enc: null, mode: '' });
  if (was && notify) ctlSendAny({ t: 'mic', on: false });
  updateMicBtn();
}

async function restartMic() { if (mic.on) { stopMic(false); await startMic(); } }

function updateMicBtn() {
  const b = $('#vbMic');
  b.classList.toggle('on', mic.on);
  b.classList.toggle('warn', mic.on && !!view.micHost && !view.micHost.ok);
  if (!mic.on) b.classList.remove('speaking');
  b.title = mic.on
    ? (view.micHost && !view.micHost.ok ? 'Mikrofon be – de a fő gépen nincs VB-CABLE' : 'Mikrofon be (a fő gépen „CABLE Output” néven érhető el) – kattints a kikapcsoláshoz')
    : 'Mikrofonom küldése a fő gépre (ott mikrofonként jelenik meg)';
}

async function renderMicMenu() {
  const m = $('#vbMicMenu');
  m.innerHTML = '<div class="mm-title">Mikrofon</div><div class="mm-note">Eszközök keresése…</div>';
  const list = await listMics(true);
  m.innerHTML = '<div class="mm-title">Mikrofon</div>';
  if (!list.length) { m.insertAdjacentHTML('beforeend', '<div class="mm-note">Nem található mikrofon ezen a gépen.</div>'); return; }
  const cur = S.micId && list.some(d => d.deviceId === S.micId) ? S.micId : (list.find(d => d.deviceId === 'default') || list[0]).deviceId;
  list.forEach((d, i) => {
    const b = document.createElement('button');
    b.textContent = micLabel(d, i); b.title = b.textContent;
    b.className = d.deviceId === cur ? 'sel' : '';
    b.onclick = async () => {
      S.micId = d.deviceId === 'default' ? '' : d.deviceId; saveSettings(); syncMicSelect();
      m.classList.add('hidden');
      if (mic.on) await restartMic(); else await startMic();
    };
    m.appendChild(b);
  });
  const note = view.micHost ? (view.micHost.ok ? `A fő gépen: ${view.micHost.name} → „CABLE Output” mikrofon` : 'A fő gépen nincs VB-CABLE telepítve') : '';
  if (note) m.insertAdjacentHTML('beforeend', `<div class="mm-note">${note.replace(/</g, '&lt;')}</div>`);
}

$('#vbMic').onclick = () => mic.on ? stopMic(true) : startMic();
$('#vbMicDev').onclick = e => {
  e.stopPropagation();
  const m = $('#vbMicMenu');
  if (m.classList.toggle('hidden')) return;
  renderMicMenu();
};
document.addEventListener('pointerdown', e => { if (!e.target.closest('#vbMicBox')) $('#vbMicMenu').classList.add('hidden'); });

/* beállítások: saját mikrofon + a fő gép virtuális mikrofonjának állapota */
async function syncMicSelect(unlock) {
  const sel = $('#setMic');
  const list = await listMics(unlock);
  sel.innerHTML = '';
  if (!list.some(d => d.deviceId === 'default')) sel.add(new Option('Alapértelmezett', ''));
  list.forEach((d, i) => sel.add(new Option(micLabel(d, i), d.deviceId === 'default' ? '' : d.deviceId)));
  sel.value = list.some(d => d.deviceId === S.micId) ? S.micId : '';
}
$('#setMic').onchange = e => { S.micId = e.target.value; saveSettings(); restartMic(); };
$('#setMic').addEventListener('pointerdown', () => { if (![...$('#setMic').options].some(o => o.value && o.textContent && !/^Mikrofon \d+$/.test(o.textContent))) syncMicSelect(true); }, { once: true });
if (navigator.mediaDevices) navigator.mediaDevices.addEventListener('devicechange', () => { syncMicSelect(false); if (!$('#vbMicMenu').classList.contains('hidden')) renderMicMenu(); });

async function refreshMicHost() {
  const st = await micHostStatus();
  const box = $('#micHost');
  box.classList.toggle('ok', !!st.device); box.classList.toggle('bad', !st.device);
  $('#micHostText').textContent = st.device ? `Virtuális mikrofon: ${st.device}${st.running ? ' · élő' : ''}` : 'Nincs virtuális mikrofon (VB-CABLE)';
  $('#micHostHint').textContent = st.device
    ? 'Ha egy néző bekapcsolja a mikrofonját, a hangja itt a „CABLE Output” mikrofonon szól. Discordban, Teamsben, játékban ezt válaszd bemenetnek.'
    : 'Hogy a nézők hangja mikrofonként jelenjen meg ezen a gépen, telepítsd az ingyenes VB-CABLE meghajtót (egyszeri, újraindítás után működik).';
  $('#micInstall').classList.toggle('hidden', !!st.device);
}
$('#micInstall').onclick = () => api.openUrl('https://vb-audio.com/Cable/').catch(e => toast(String(e), 'bad'));
FX.fillRange($('#vbVol'));
let isFull = false;
function setFullscreen(on) { isFull = on; document.body.classList.toggle('fullscreen', on); api.fullscreen(on); }
$('#vbFull').onclick = () => setFullscreen(!isFull);
// nincs dupla kattintásos teljes képernyő / nagyítás (dupla kattintás vezérléskor a távoli gépre megy)
rv.addEventListener('dblclick', e => e.preventDefault());
addEventListener('wheel', e => { if (e.ctrlKey) e.preventDefault(); }, { passive: false });
addEventListener('keydown', e => { if (e.ctrlKey && !view.control && ['Equal', 'Minus', 'Digit0', 'NumpadAdd', 'NumpadSubtract', 'Numpad0'].includes(e.code)) e.preventDefault(); }, true);
['gesturestart', 'gesturechange'].forEach(t => addEventListener(t, e => e.preventDefault()));
addEventListener('keydown', e => {
  if (viewerEl.classList.contains('hidden') || view.control) return;
  if (e.key === 'F11') { e.preventDefault(); setFullscreen(!isFull); }
  if (e.key === 'Escape' && isFull) setFullscreen(false);
});

/* ================= kezdőlap vezérlők ================= */
const remoteInput = $('#remoteId');
remoteInput.addEventListener('input', () => {
  const pos = remoteInput.selectionStart, before = remoteInput.value.length;
  remoteInput.value = fmtId(remoteInput.value.replace(/\D/g, '').slice(0, 9));
  const diff = remoteInput.value.length - before;
  remoteInput.setSelectionRange(pos + diff, pos + diff);
});
remoteInput.addEventListener('keydown', e => { if (e.key === 'Enter') connectTo(remoteInput.value); });
$('#connectBtn').onclick = () => connectTo(remoteInput.value);

function copyId() {
  if (!myId) return;
  navigator.clipboard.writeText(myId).then(() => toast('Azonosító vágólapra másolva', 'ok'));
}
$('#myId').onclick = copyId;

// legutóbbiak
function getRecent() { return safeJSON(localStorage.getItem('gs.recent')) || []; }
function addRecent(id, name) {
  const list = getRecent().filter(r => r.id !== id);
  list.unshift({ id, name, t: Date.now() });
  localStorage.setItem('gs.recent', JSON.stringify(list.slice(0, 6)));
  renderRecent();
}
function renderRecent() {
  const ul = $('#recentList');
  const list = getRecent();
  ul.innerHTML = '';
  if (!list.length) { ul.innerHTML = '<li class="empty" style="--i:0">Még nincs korábbi kapcsolat</li>'; return; }
  list.forEach((r, i) => {
    const li = document.createElement('li');
    li.style.setProperty('--i', i);
    li.innerHTML = '<div class="av"></div><div class="rn"><b></b><small></small></div><svg viewBox="0 0 24 24"><path d="m9 6 6 6-6 6"/></svg>';
    li.querySelector('.av').textContent = (r.name || '#')[0].toUpperCase();
    li.querySelector('b').textContent = r.name || 'Ismeretlen gép';
    li.querySelector('small').textContent = fmtId(r.id);
    li.onclick = () => { remoteInput.value = fmtId(r.id); connectTo(r.id); };
    ul.appendChild(li);
  });
}
$('#clearRecent').onclick = () => { localStorage.removeItem('gs.recent'); renderRecent(); };

// forrás kiválasztása: a rendszer választója nyílik meg
$('#pickSource').onclick = async () => {
  try {
    if (useNative() && !host.native) { const i = await startNative().catch(e => { toast('A natív rögzítés nem indult el (' + e + '), böngészős mód', 'bad'); return null; }); if (i) { toast('Natív rögzítés: ' + (i.encoder || ''), 'ok'); return; } }
    else if (host.native) { toast('Natív rögzítés fut: minden monitor elérhető, a néző választhat', 'ok'); return; }
    host.srcs.length ? await recapture() : setSources(await captureAll()); toast('Forrás kiválasztva', 'ok');
  }
  catch (e) { if (e.name !== 'NotAllowedError' && e.name !== 'AbortError') toast('Forrásválasztás sikertelen: ' + e.message, 'bad'); }
};
$$('[data-close]').forEach(b => b.onclick = () => closeModal(b.closest('.modal')));

$('#allowControl').checked = S.allowControl;
$('#allowControl').onchange = e => {
  S.allowControl = e.target.checked; saveSettings();
  for (const p of host.peers.values()) { p.control = S.allowControl; sendPerm(p); }
  if (!S.allowControl) api.releaseAll();
  if (host.peers.size) toast(S.allowControl ? 'Távvezérlés engedélyezve' : 'Távvezérlés letiltva', S.allowControl ? 'ok' : '');
};
$('#shareAudio').checked = S.audio;
$('#shareAudio').onchange = e => { S.audio = e.target.checked; saveSettings(); if (host.srcs.length) toast('A hang beállítás a következő forrásválasztáskor lép életbe'); };

/* ================= navigáció ================= */
$$('.nav-btn').forEach((b, i) => b.onclick = () => {
  $$('.nav-btn').forEach(x => x.classList.toggle('active', x === b));
  $('.nav-indicator').style.transform = `translateY(${i * 60}px)`;
  $$('.view').forEach(v => v.classList.toggle('active', v.id === 'view-' + b.dataset.view));
  // újraindítjuk a belépő animációkat
  if (b.dataset.view === 'settings') { refreshMicHost(); syncMicSelect(false); }
  $$('#view-' + b.dataset.view + ' .reveal').forEach(el => { el.style.animation = 'none'; void el.offsetWidth; el.style.animation = ''; });
});

/* ================= beállítások felület ================= */
function bindSettings() {
  const seg = $('#presetSeg');
  const setSeg = v => {
    const btns = [...seg.querySelectorAll('button')];
    const i = btns.findIndex(b => b.dataset.v === v);
    btns.forEach((b, j) => b.classList.toggle('on', j === i));
    seg.querySelector('.seg-pill').style.transform = `translateX(${i * 100}%)`;
  };
  setSeg(S.preset);
  seg.querySelectorAll('button').forEach(b => b.onclick = () => { S.preset = b.dataset.v; setSeg(S.preset); onQualityChange(); });

  const sel = (id, key, num) => { const el = $(id); el.value = String(S[key]); el.onchange = () => { S[key] = num ? +el.value : el.value; onQualityChange(); }; };
  sel('#setRes', 'res'); sel('#setFps', 'fps', true); sel('#setCodec', 'codec');
  const eng = $('#setEngine');
  if (eng) {
    if (!api.native) { eng.value = 'browser'; eng.disabled = true; }
    else eng.value = S.engine;
    eng.onchange = () => { S.engine = eng.value; saveSettings(); if (host.srcs.length) toast('A rögzítő motor a következő megosztáskor vált'); };
  }
  syncMicSelect(false); refreshMicHost();
  const rng = (id, out, key, fmt) => {
    const el = $(id); el.value = S[key]; $(out).textContent = fmt(S[key]); FX.fillRange(el);
    el.oninput = () => { S[key] = +el.value; $(out).textContent = fmt(S[key]); };
    el.onchange = onQualityChange;
  };
  rng('#setBitrate', '#bitrateOut', 'bitrate', v => v + ' Mbit/s');
  rng('#setAudioBr', '#audioBrOut', 'audioBr', v => v + ' kbit/s');

  $('#setServer').value = S.server;
  $('#setName').value = S.name;
  $('#saveNet').onclick = () => {
    S.server = wsUrl($('#setServer').value) || DEFAULTS.server;
    $('#setServer').value = S.server;
    S.name = $('#setName').value.trim() || S.name;
    saveSettings();
    signal.connect(wsUrl(S.server));
    toast('Mentve, újracsatlakozás…', 'ok');
  };
  $('#setFx').checked = S.fx; FX.setParticles(S.fx);
  $('#setFx').onchange = e => { S.fx = e.target.checked; FX.setParticles(S.fx); saveSettings(); };
  $('#setMulti').checked = S.multiMon;
  $('#setMulti').onchange = e => { S.multiMon = e.target.checked; saveSettings(); };
  $('#setTilt').checked = S.tilt; FX.setTilt(S.tilt);
  $('#setTilt').onchange = e => { S.tilt = e.target.checked; FX.setTilt(S.tilt); saveSettings(); };
}

let qT;
function onQualityChange() {
  saveSettings();
  clearTimeout(qT);
  qT = setTimeout(async () => {
    if (!host.srcs.length) return;
    if (host.native) api.native.config(Math.round(S.bitrate * 1000), +S.fps).catch(() => {});
    for (const src of host.srcs) { if (!src.track) continue; src.track.contentHint = PRESETS[S.preset].hint; src.rate = null; }
    await updateTrackRates();
    for (const p of host.peers.values()) await applyEncoding(p);
    toast('Minőségi beállítások alkalmazva', 'ok');
  }, 300);
}

/* ================= ablak ================= */
$$('[data-win]').forEach(b => b.onclick = () => ({ min: api.minimize, max: api.maximize, close: api.close })[b.dataset.win]());

document.addEventListener('visibilitychange', () => FX.pause(document.hidden || !viewerEl.classList.contains('hidden')));


/* ================= frissítések (GitHub Releases) ================= */
let appVersion = '0.0.0', pendingUpdate = null;
function normRepo(v) {
  v = String(v || '').trim().replace(/\.git$/, '').replace(/\/+$/, '');
  const m = /github\.com\/([^/]+\/[^/]+)/i.exec(v);
  return m ? m[1] : v;
}
function verNum(v) { return String(v || '').replace(/^v/i, '').split(/[.\-+]/).slice(0, 3).map(x => parseInt(x, 10) || 0); }
function newer(a, b) { const x = verNum(a), y = verNum(b); for (let i = 0; i < 3; i++) { if (x[i] !== y[i]) return x[i] > y[i]; } return false; }

async function checkUpdate(manual) {
  const repo = normRepo(S.updateRepo);
  const st = $('#updStatus');
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo)) { if (manual) st.textContent = 'Add meg a GitHub tárolót (felhasználó/tároló).'; return; }
  if (manual) st.textContent = 'Keresés…';
  try {
    const r = await fetch(`https://api.github.com/repos/${repo}/releases/latest`, { headers: { Accept: 'application/vnd.github+json' } });
    if (r.status === 404) { st.textContent = 'Még nincs kiadás (Release) ebben a tárolóban.'; return; }
    if (!r.ok) throw new Error('HTTP ' + r.status);
    const rel = await r.json();
    const asset = (rel.assets || []).find(a => /^glassshare.*\.exe$/i.test(a.name) && !/szerver|server/i.test(a.name));
    if (!newer(rel.tag_name, appVersion)) { st.textContent = `A legfrissebb verziót használod (v${appVersion}).`; return; }
    if (!asset) { st.textContent = `Van új kiadás (${rel.tag_name}), de nincs benne GlassShare.exe.`; return; }
    pendingUpdate = { tag: rel.tag_name, url: asset.browser_download_url, notes: (rel.name || '').trim() };
    st.textContent = `Új verzió: ${rel.tag_name}`;
    $('#ubTitle').textContent = `Új verzió érhető el: ${rel.tag_name}`;
    $('#ubSub').textContent = `Jelenlegi: v${appVersion}${pendingUpdate.notes && pendingUpdate.notes !== rel.tag_name ? ' · ' + pendingUpdate.notes : ''}`;
    $('#updBanner').classList.remove('hidden');
  } catch (e) {
    if (manual) st.textContent = 'Nem sikerült ellenőrizni: ' + e.message;
  }
}
$('#ubLater').onclick = () => $('#updBanner').classList.add('hidden');
$('#ubInstall').onclick = async () => {
  if (!pendingUpdate) return;
  if (host.peers.size || view.pc) { toast('Előbb bontsd a kapcsolatot, utána frissíts', 'bad'); return; }
  const b = $('#ubInstall');
  b.classList.add('loading'); b.querySelector('.btn-label').textContent = 'Letöltés';
  try {
    if (!api.installUpdate) throw new Error('csak az asztali appban működik');
    await api.installUpdate(pendingUpdate.url); // siker esetén az app bezárul és újraindul
  } catch (e) {
    b.classList.remove('loading'); b.querySelector('.btn-label').textContent = 'Frissítés';
    toast('Frissítés sikertelen: ' + (e.message || e), 'bad');
  }
};
$('#checkUpd').onclick = () => { S.updateRepo = normRepo($('#setRepo').value); $('#setRepo').value = S.updateRepo; saveSettings(); checkUpdate(true); };

/* ================= indulás ================= */
(async () => {
  const info = await api.info();
  appVersion = info.version || appVersion;
  S.updateRepo = normRepo(S.updateRepo); $('#setRepo').value = S.updateRepo || '';
  if (!S.name) { S.name = info.hostname; saveSettings(); }
  bindSettings();
  renderRecent();
  updateCtlBtn();
  $('#about').textContent = `GlassShare v${info.version} · Tauri + Rust · WebView2 ${navigator.userAgent.match(/Edg\/([\d.]+)/)?.[1] || navigator.userAgent.match(/Chrome\/([\d.]+)/)?.[1] || '—'}`;
  const cached = localStorage.getItem('gs.id');
  if (cached) renderMyId(cached);
  signal.connect(wsUrl(S.server));
  setTimeout(() => checkUpdate(false), 3000);
  setInterval(() => checkUpdate(false), 6 * 3600 * 1000);
})();

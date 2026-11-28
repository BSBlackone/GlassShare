// GlassShare – alkalmazás logika (jelzés + WebRTC + felület)
'use strict';
const $ = s => document.querySelector(s);
const $$ = s => [...document.querySelectorAll(s)];
const api = window.glass || {
  // böngészős előnézethez (Electron nélkül)
  info: async () => ({ hostname: 'Böngésző', version: 'dev' }), listSources: async () => [], selectSource: async () => true,
  minimize() {}, maximize() {}, close() {}, fullscreen() {}, onWinState() {},
};

/* ================= beállítások ================= */
const DEFAULTS = {
  server: 'ws://localhost:8080', preset: 'balanced', res: 'native', fps: 60, bitrate: 20,
  codec: 'H264', audioBr: 320, fx: true, tilt: true, name: '', audio: true,
};
const S = Object.assign({}, DEFAULTS, safeJSON(localStorage.getItem('gs.settings')) || {});
function saveSettings() { try { localStorage.setItem('gs.settings', JSON.stringify(S)); } catch {} }
function safeJSON(s) { try { return JSON.parse(s); } catch { return null; } }
const PRESETS = {
  speed: { hint: 'motion', degradation: 'maintain-framerate' },
  balanced: { hint: 'motion', degradation: 'balanced' },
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
  stream: null,
  source: { id: null, name: 'Elsődleges képernyő', thumb: null },
  peers: new Map(), // viewerId -> { pc, video, audio, pending: [] }
  queue: [],
};

function captureConstraints() {
  const v = { frameRate: { ideal: +S.fps, max: +S.fps } };
  if (S.res !== 'native') v.height = { max: +S.res };
  return v;
}

async function startCapture() {
  await api.selectSource(host.source.id, S.audio);
  let stream;
  const audio = S.audio ? { echoCancellation: false, noiseSuppression: false, autoGainControl: false, channelCount: 2, sampleRate: 48000 } : false;
  try {
    stream = await navigator.mediaDevices.getDisplayMedia({ video: captureConstraints(), audio });
  } catch (e) {
    console.warn('getDisplayMedia, második próbálkozás egyszerűbb beállításokkal', e);
    stream = await navigator.mediaDevices.getDisplayMedia({ video: true, audio: !!S.audio });
  }
  const vt = stream.getVideoTracks()[0];
  if (vt) vt.contentHint = PRESETS[S.preset].hint;
  const at = stream.getAudioTracks()[0];
  if (at) at.contentHint = 'music';
  return stream;
}

async function ensureCapture() {
  if (host.stream) return host.stream;
  host.stream = await startCapture();
  $('#localPreview').srcObject = new MediaStream(host.stream.getVideoTracks());
  return host.stream;
}

async function recapture() {
  if (!host.stream) return;
  const old = host.stream;
  host.stream = await startCapture();
  $('#localPreview').srcObject = new MediaStream(host.stream.getVideoTracks());
  for (const p of host.peers.values()) {
    await p.video.sender.replaceTrack(host.stream.getVideoTracks()[0] || null);
    await p.audio.sender.replaceTrack(host.stream.getAudioTracks()[0] || null);
  }
  old.getTracks().forEach(t => t.stop());
  toast('Forrás frissítve', 'ok');
}

function stopCapture() {
  if (host.stream) host.stream.getTracks().forEach(t => t.stop());
  host.stream = null;
  $('#localPreview').srcObject = null;
}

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
  try {
    const vp = p.video.sender.getParameters();
    if (!vp.encodings || !vp.encodings.length) vp.encodings = [{}];
    Object.assign(vp.encodings[0], { maxBitrate: S.bitrate * 1e6, maxFramerate: +S.fps, priority: 'high', networkPriority: 'high', scaleResolutionDownBy: 1 });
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

async function hostCreatePeer(viewerId, name) {
  const stream = await ensureCapture();
  const pc = new RTCPeerConnection({ iceServers, bundlePolicy: 'max-bundle', rtcpMuxPolicy: 'require' });
  const video = pc.addTransceiver(stream.getVideoTracks()[0], {
    direction: 'sendonly', streams: [stream],
    sendEncodings: [{ maxBitrate: S.bitrate * 1e6, maxFramerate: +S.fps, priority: 'high', networkPriority: 'high' }],
  });
  const audio = pc.addTransceiver(stream.getAudioTracks()[0] || 'audio', {
    direction: 'sendonly', streams: [stream],
    sendEncodings: [{ maxBitrate: S.audioBr * 1000, priority: 'high', networkPriority: 'high' }],
  });
  preferCodec(video);
  const p = { pc, video, audio, name, pending: [], last: null };
  host.peers.set(viewerId, p);

  pc.onicecandidate = e => { if (e.candidate) signal.send({ type: 'signal', to: viewerId, data: { candidate: e.candidate.toJSON() } }); };
  pc.onconnectionstatechange = () => {
    const st = pc.connectionState;
    if (st === 'connected') { applyEncoding(p); toast(`${name || fmtId(viewerId)} csatlakozott`, 'ok'); }
    if (st === 'failed') { pc.restartIce(); hostOffer(viewerId, true); }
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
  signal.send({ type: 'signal', to: viewerId, data: { sdp: p.pc.localDescription.toJSON(), opts: { bitrate: S.bitrate, audioBr: S.audioBr }, name: S.name } });
}

function hostDropPeer(viewerId, notify = true) {
  const p = host.peers.get(viewerId);
  if (!p) return;
  if (notify) signal.send({ type: 'hangup', to: viewerId });
  p.pc.close();
  host.peers.delete(viewerId);
  toast(`${p.name || fmtId(viewerId)} lecsatlakozott`);
  if (!host.peers.size) stopCapture();
  updateHostUI();
}

function updateHostUI() {
  const live = host.peers.size > 0;
  $('#liveBadge').classList.toggle('hidden', !live);
  $('#hostLive').classList.toggle('hidden', !live);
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
  openModal($('#incomingModal'));
  try { new Notification('GlassShare', { body: `${name} csatlakozni szeretne` }); } catch {}
}
function nextIncoming() { host.queue.shift(); closeModal($('#incomingModal')); if (host.queue.length) setTimeout(showIncoming, 350); }
$('#acceptBtn').onclick = async () => {
  const msg = host.queue[0];
  nextIncoming();
  if (!msg) return;
  signal.send({ type: 'accept', to: msg.from });
  try { await hostCreatePeer(msg.from, msg.name); }
  catch (e) { console.error(e); toast('Nem sikerült elindítani a képernyőrögzítést: ' + e.message, 'bad'); signal.send({ type: 'hangup', to: msg.from }); hostDropPeer(msg.from, false); }
};
$('#rejectBtn').onclick = () => { const msg = host.queue[0]; if (msg) signal.send({ type: 'reject', to: msg.from }); nextIncoming(); };
$('#stopShare').onclick = () => { [...host.peers.keys()].forEach(id => hostDropPeer(id)); };

/* ================= NÉZŐ oldal ================= */
const view = { target: null, pc: null, pending: [], timer: null, statsT: null, last: null, name: '' };
const viewerEl = $('#viewer'), rv = $('#remoteVideo');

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
  clearTimeout(view.timer); clearInterval(view.statsT);
  if (view.pc) view.pc.close();
  view.pc = null; view.target = null; view.pending = []; view.last = null;
  rv.srcObject = null;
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
  if (hp) {
    if (d.sdp) { await hp.pc.setRemoteDescription(d.sdp); for (const c of hp.pending.splice(0)) await hp.pc.addIceCandidate(c).catch(() => {}); }
    else if (d.candidate) { if (hp.pc.remoteDescription) hp.pc.addIceCandidate(d.candidate).catch(() => {}); else hp.pending.push(d.candidate); }
    return;
  }
  // néző oldal
  if (msg.from !== view.target) return;
  if (d.sdp && d.sdp.type === 'offer') {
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

function createViewerPc(hostId) {
  const pc = new RTCPeerConnection({ iceServers, bundlePolicy: 'max-bundle', rtcpMuxPolicy: 'require' });
  view.pc = pc;
  const ms = new MediaStream();
  rv.srcObject = ms;
  pc.ontrack = e => {
    // nulla késleltetésű lejátszás: a jitter puffert a minimumra húzzuk
    try { e.receiver.jitterBufferTarget = 0; } catch {}
    try { e.receiver.playoutDelayHint = 0; } catch {}
    ms.addTrack(e.track);
    rv.play().catch(() => {});
  };
  pc.onicecandidate = e => { if (e.candidate) signal.send({ type: 'signal', to: hostId, data: { candidate: e.candidate.toJSON() } }); };
  pc.onconnectionstatechange = () => {
    const st = pc.connectionState;
    if (st === 'connected') { clearTimeout(view.timer); startViewerStats(); }
    if (st === 'disconnected' || st === 'failed') {
      $('#viewerWait').classList.remove('fade');
      $('#waitTitle').textContent = 'Kapcsolat megszakadt';
      $('#waitSub').textContent = 'Újrakapcsolódás…';
    }
  };
  rv.onplaying = () => $('#viewerWait').classList.add('fade');
}

rv.addEventListener('resize', () => { if (rv.videoWidth) $('#viewerWait').classList.add('fade'); });

/* ================= statisztika ================= */
async function readStats(pc, kind, prevRef) {
  const r = await pc.getStats();
  const out = {};
  let rtp, pair, local, codec;
  r.forEach(s => {
    if (s.type === kind && s.kind === 'video') rtp = s;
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
    prevRef.last = { bytes, ts: rtp.timestamp };
  }
  return out;
}

function latClass(ms) { return ms == null ? '' : ms < 80 ? 'lat-good' : ms < 160 ? 'lat-mid' : 'lat-bad'; }
const hwLabel = impl => /MediaFoundation|D3D|NVENC|QSV|AMF|VAAPI|VideoToolbox|External/i.test(impl) ? 'hardveres' : impl ? 'szoftveres' : '—';

function startViewerStats() {
  clearInterval(view.statsT);
  view.statsT = setInterval(async () => {
    if (!view.pc) return;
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
    $('#statsPanel').innerHTML = rows.map(([k, v]) => `<span>${k}</span>${String(v).startsWith('<b') ? v : `<b>${v}</b>`}`).join('');
  }, 1000);
}

setInterval(async () => {
  const first = host.peers.values().next().value;
  if (!first) return;
  const s = await readStats(first.pc, 'outbound-rtp', first).catch(() => null);
  if (!s) return;
  const limits = { none: 'nincs', bandwidth: 'sávszélesség', cpu: 'processzor', other: 'egyéb' };
  $('#hostStats').innerHTML = [
    ['Felbontás', s.res], ['FPS', Math.round(s.fps)], ['Bitráta', s.bitrate ? fmtBits(s.bitrate) : '—'], ['Ping', s.rtt != null ? s.rtt + ' ms' : '—'],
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
$('#vbMute').onclick = () => { rv.muted = !rv.muted; $('#vbMute').classList.toggle('muted', rv.muted); };
$('#vbVol').oninput = e => { rv.volume = +e.target.value; rv.muted = rv.volume === 0; $('#vbMute').classList.toggle('muted', rv.muted); };
FX.fillRange($('#vbVol'));
let isFull = false;
function setFullscreen(on) { isFull = on; document.body.classList.toggle('fullscreen', on); api.fullscreen(on); }
$('#vbFull').onclick = () => setFullscreen(!isFull);
rv.ondblclick = () => setFullscreen(!isFull);
addEventListener('keydown', e => {
  if (viewerEl.classList.contains('hidden')) return;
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

// forrásválasztó
let sourceCache = [], sourceTab = 'screen';
async function openSourcePicker() {
  openModal($('#sourceModal'));
  const grid = $('#sourceGrid');
  grid.innerHTML = '<div class="skeleton"></div>'.repeat(6);
  sourceCache = await api.listSources().catch(() => []);
  renderSources();
}
function renderSources() {
  const grid = $('#sourceGrid');
  const list = sourceCache.filter(s => s.type === sourceTab);
  grid.innerHTML = list.length ? '' : '<p class="hint">Nem található forrás.</p>';
  list.forEach((s, i) => {
    const b = document.createElement('button');
    b.className = 'src' + (s.id === host.source.id ? ' sel' : '');
    b.style.setProperty('--i', i);
    b.innerHTML = '<img class="th"><div class="sn"></div>';
    b.querySelector('.th').src = s.thumbnail;
    const sn = b.querySelector('.sn');
    if (s.icon) { const ic = document.createElement('img'); ic.src = s.icon; sn.appendChild(ic); }
    const nm = document.createElement('span');
    nm.textContent = s.type === 'screen' ? `${s.name}${s.size ? ` · ${s.size.width}×${s.size.height}` : ''}` : s.name;
    sn.appendChild(nm);
    b.onclick = () => chooseSource(s);
    grid.appendChild(b);
  });
}
async function chooseSource(s) {
  host.source = { id: s.id, name: s.type === 'screen' ? s.name : s.name, thumb: s.thumbnail };
  $('#sourceName').textContent = host.source.name;
  $('#sourceThumb').innerHTML = `<img src="${s.thumbnail}">`;
  closeModal($('#sourceModal'));
  if (host.stream) await recapture().catch(e => toast('Forrásváltás sikertelen: ' + e.message, 'bad'));
}
$('#pickSource').onclick = openSourcePicker;
$$('#sourceTabs button').forEach(b => b.onclick = () => {
  sourceTab = b.dataset.t;
  $$('#sourceTabs button').forEach(x => x.classList.toggle('active', x === b));
  $('#sourceTabs').classList.toggle('second', sourceTab === 'window');
  renderSources();
});
$$('[data-close]').forEach(b => b.onclick = () => closeModal(b.closest('.modal')));
$$('.modal').forEach(m => m.addEventListener('mousedown', e => { if (e.target === m && m.id !== 'incomingModal') closeModal(m); }));

$('#shareAudio').checked = S.audio;
$('#shareAudio').onchange = e => { S.audio = e.target.checked; saveSettings(); if (host.stream) recapture().catch(() => {}); };

/* ================= navigáció ================= */
$$('.nav-btn').forEach((b, i) => b.onclick = () => {
  $$('.nav-btn').forEach(x => x.classList.toggle('active', x === b));
  $('.nav-indicator').style.transform = `translateY(${i * 60}px)`;
  $$('.view').forEach(v => v.classList.toggle('active', v.id === 'view-' + b.dataset.view));
  // újraindítjuk a belépő animációkat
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
    S.server = $('#setServer').value.trim() || DEFAULTS.server;
    S.name = $('#setName').value.trim() || S.name;
    saveSettings();
    signal.connect(S.server);
    toast('Mentve, újracsatlakozás…', 'ok');
  };
  $('#setFx').checked = S.fx; FX.setParticles(S.fx);
  $('#setFx').onchange = e => { S.fx = e.target.checked; FX.setParticles(S.fx); saveSettings(); };
  $('#setTilt').checked = S.tilt; FX.setTilt(S.tilt);
  $('#setTilt').onchange = e => { S.tilt = e.target.checked; FX.setTilt(S.tilt); saveSettings(); };
}

let qT;
function onQualityChange() {
  saveSettings();
  clearTimeout(qT);
  qT = setTimeout(async () => {
    if (!host.stream) return;
    const vt = host.stream.getVideoTracks()[0];
    if (vt) {
      vt.contentHint = PRESETS[S.preset].hint;
      await vt.applyConstraints(captureConstraints()).catch(e => console.warn(e));
    }
    for (const p of host.peers.values()) await applyEncoding(p);
    toast('Minőségi beállítások alkalmazva', 'ok');
  }, 300);
}

/* ================= ablak ================= */
$$('[data-win]').forEach(b => b.onclick = () => ({ min: api.minimize, max: api.maximize, close: api.close })[b.dataset.win]());
api.onWinState(s => { if (s !== 'full' && isFull) { isFull = false; document.body.classList.remove('fullscreen'); } });
document.addEventListener('visibilitychange', () => FX.pause(document.hidden || !viewerEl.classList.contains('hidden')));

/* ================= indulás ================= */
(async () => {
  const info = await api.info();
  if (!S.name) { S.name = info.hostname; saveSettings(); }
  bindSettings();
  renderRecent();
  $('#about').textContent = `GlassShare v${info.version} · Electron ${navigator.userAgent.match(/Electron\/([\d.]+)/)?.[1] || '—'} · Chromium ${navigator.userAgent.match(/Chrome\/([\d.]+)/)?.[1] || '—'}`;
  const cached = localStorage.getItem('gs.id');
  if (cached) renderMyId(cached);
  signal.connect(S.server);
})();

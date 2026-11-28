// GlassShare signaling server
// Csak a kapcsolatfelvételhez kell (azonosítók, ajánlat/válasz, ICE jelöltek).
// A kép és a hang NEM megy át rajta: az közvetlenül (P2P) vagy TURN-ön keresztül folyik.
'use strict';
const http = require('http');
const crypto = require('crypto');
const { WebSocketServer } = require('ws');

const PORT = Number(process.env.PORT || 8080);

// ICE szerverek, amiket a kliensek megkapnak.
// TURN_URLS: vesszővel elválasztva, pl. "turn:turn.example.com:3478,turns:turn.example.com:5349"
// TURN_SECRET: coturn "use-auth-secret" módhoz (ideiglenes jelszavakat generálunk)
// vagy TURN_USERNAME + TURN_CREDENTIAL fix jelszóhoz.
function iceServersFor(id) {
  const list = [
    { urls: ['stun:stun.l.google.com:19302', 'stun:stun1.l.google.com:19302'] },
    { urls: 'stun:stun.cloudflare.com:3478' },
  ];
  const turnUrls = (process.env.TURN_URLS || '').split(',').map(s => s.trim()).filter(Boolean);
  if (turnUrls.length) {
    if (process.env.TURN_SECRET) {
      const expiry = Math.floor(Date.now() / 1000) + 24 * 3600;
      const username = `${expiry}:${id}`;
      const credential = crypto.createHmac('sha1', process.env.TURN_SECRET).update(username).digest('base64');
      list.push({ urls: turnUrls, username, credential });
    } else {
      list.push({ urls: turnUrls, username: process.env.TURN_USERNAME || '', credential: process.env.TURN_CREDENTIAL || '' });
    }
  }
  return list;
}

const clients = new Map(); // id -> ws

function newId() {
  let id;
  do { id = String(crypto.randomInt(100_000_000, 999_999_999)); } while (clients.has(id));
  return id;
}

function send(ws, msg) {
  if (ws && ws.readyState === 1) ws.send(JSON.stringify(msg));
}

const server = http.createServer((req, res) => {
  res.writeHead(200, { 'content-type': 'application/json' });
  res.end(JSON.stringify({ ok: true, name: 'GlassShare signaling', online: clients.size }));
});

const wss = new WebSocketServer({ server, maxPayload: 256 * 1024 });

wss.on('connection', (ws, req) => {
  ws.isAlive = true;
  ws.on('pong', () => { ws.isAlive = true; });
  ws.id = null;

  ws.on('message', raw => {
    let msg;
    try { msg = JSON.parse(raw); } catch { return; }
    if (!msg || typeof msg.type !== 'string') return;

    if (msg.type === 'register') {
      if (ws.id) return;
      // a kliens kérheti a korábbi azonosítóját, ha szabad
      const wanted = typeof msg.id === 'string' && /^\d{9}$/.test(msg.id) ? msg.id : null;
      const old = wanted && clients.get(wanted);
      if (wanted && old && old.readyState !== 1) clients.delete(wanted);
      ws.id = wanted && !clients.has(wanted) ? wanted : newId();
      ws.name = String(msg.name || '').slice(0, 40);
      clients.set(ws.id, ws);
      send(ws, { type: 'registered', id: ws.id, iceServers: iceServersFor(ws.id) });
      return;
    }

    if (!ws.id) return;
    const target = typeof msg.to === 'string' ? clients.get(msg.to) : null;

    switch (msg.type) {
      case 'connect': // néző kapcsolódni szeretne
        if (!target || msg.to === ws.id) return send(ws, { type: 'error', code: 'offline', to: msg.to });
        send(target, { type: 'incoming', from: ws.id, name: ws.name });
        break;
      case 'accept':
      case 'reject':
      case 'signal':
      case 'hangup':
        if (!target) return send(ws, { type: 'error', code: 'offline', to: msg.to });
        send(target, { type: msg.type, from: ws.id, name: ws.name, data: msg.data });
        break;
      case 'ping':
        send(ws, { type: 'pong' });
        break;
    }
  });

  ws.on('close', () => {
    if (ws.id && clients.get(ws.id) === ws) clients.delete(ws.id);
  });
});

// halott kapcsolatok takarítása
setInterval(() => {
  for (const ws of wss.clients) {
    if (!ws.isAlive) { ws.terminate(); continue; }
    ws.isAlive = false;
    ws.ping();
  }
}, 25_000);

server.listen(PORT, () => console.log(`GlassShare jelzőszerver fut: ws://0.0.0.0:${PORT}`));

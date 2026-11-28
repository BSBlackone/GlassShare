// Vizuális effektek: részecskék, kurzor-fény, 3D döntés, hullám-kattintás
'use strict';
window.FX = (() => {
  const state = { particles: true, tilt: true, paused: false };
  const canvas = document.getElementById('particles');
  const ctx = canvas.getContext('2d');
  let W = 0, H = 0, dpr = 1, pts = [];
  const mouse = { x: -9999, y: -9999 };

  function resize() {
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    W = canvas.width = innerWidth * dpr;
    H = canvas.height = innerHeight * dpr;
    canvas.style.width = innerWidth + 'px';
    canvas.style.height = innerHeight + 'px';
    const n = Math.round((innerWidth * innerHeight) / 16000);
    pts = Array.from({ length: n }, () => ({
      x: Math.random() * W, y: Math.random() * H,
      vx: (Math.random() - .5) * .25 * dpr, vy: (Math.random() - .5) * .25 * dpr,
      r: (Math.random() * 1.4 + .4) * dpr, h: Math.random() < .5 ? 255 : 190,
    }));
  }

  function frame() {
    requestAnimationFrame(frame);
    if (!state.particles || state.paused) return;
    ctx.clearRect(0, 0, W, H);
    const md = 140 * dpr, ld = 110 * dpr;
    for (const p of pts) {
      const dx = p.x - mouse.x * dpr, dy = p.y - mouse.y * dpr, d = Math.hypot(dx, dy);
      if (d < md && d > 0) { p.vx += dx / d * .04; p.vy += dy / d * .04; }
      p.vx *= .985; p.vy *= .985;
      if (Math.abs(p.vx) < .05) p.vx += (Math.random() - .5) * .02;
      if (Math.abs(p.vy) < .05) p.vy += (Math.random() - .5) * .02;
      p.x += p.vx; p.y += p.vy;
      if (p.x < 0) p.x = W; if (p.x > W) p.x = 0; if (p.y < 0) p.y = H; if (p.y > H) p.y = 0;
      ctx.beginPath(); ctx.arc(p.x, p.y, p.r, 0, 6.283);
      ctx.fillStyle = `hsla(${p.h}, 90%, 75%, .7)`; ctx.fill();
    }
    ctx.lineWidth = .6 * dpr;
    for (let i = 0; i < pts.length; i++) for (let j = i + 1; j < pts.length; j++) {
      const a = pts[i], b = pts[j], d = Math.hypot(a.x - b.x, a.y - b.y);
      if (d < ld) { ctx.strokeStyle = `rgba(160,150,255,${(1 - d / ld) * .18})`; ctx.beginPath(); ctx.moveTo(a.x, a.y); ctx.lineTo(b.x, b.y); ctx.stroke(); }
    }
  }

  const glow = document.getElementById('cursorGlow');
  addEventListener('mousemove', e => {
    mouse.x = e.clientX; mouse.y = e.clientY;
    glow.style.setProperty('--mx', e.clientX + 'px');
    glow.style.setProperty('--my', e.clientY + 'px');
  }, { passive: true });
  addEventListener('mouseleave', () => { mouse.x = mouse.y = -9999; });

  // 3D döntés + fényfolt a kártyákon
  function bindTilt(el) {
    el.addEventListener('mousemove', e => {
      const r = el.getBoundingClientRect();
      const x = (e.clientX - r.left) / r.width, y = (e.clientY - r.top) / r.height;
      el.style.setProperty('--px', x * 100 + '%');
      el.style.setProperty('--py', y * 100 + '%');
      if (!state.tilt) return;
      el.style.transform = `perspective(1100px) rotateX(${(.5 - y) * 5}deg) rotateY(${(x - .5) * 6}deg) translateY(-3px)`;
    });
    el.addEventListener('mouseleave', () => { el.style.transform = ''; el.style.setProperty('--py', '-20%'); });
  }
  document.querySelectorAll('.tilt').forEach(bindTilt);

  // hullám effekt minden gombon
  document.addEventListener('pointerdown', e => {
    const b = e.target.closest('.btn, .vb-btn, .nav-btn, .src, .source-btn');
    if (!b) return;
    const r = b.getBoundingClientRect(), s = Math.max(r.width, r.height);
    const rp = document.createElement('span');
    rp.className = 'ripple';
    rp.style.cssText = `width:${s}px;height:${s}px;left:${e.clientX - r.left - s / 2}px;top:${e.clientY - r.top - s / 2}px`;
    if (getComputedStyle(b).position === 'static') b.style.position = 'relative';
    b.style.overflow = 'hidden';
    b.appendChild(rp);
    setTimeout(() => rp.remove(), 700);
  });

  // csúszka kitöltés
  function fillRange(r) { r.style.setProperty('--fill', ((r.value - r.min) / (r.max - r.min)) * 100 + '%'); }
  document.addEventListener('input', e => { if (e.target.type === 'range') fillRange(e.target); });

  addEventListener('resize', resize);
  resize(); frame();

  return {
    setParticles(on) { state.particles = on; if (!on) ctx.clearRect(0, 0, W, H); document.body.classList.toggle('no-fx', !on); },
    setTilt(on) { state.tilt = on; },
    pause(p) { state.paused = p; },
    fillRange,
  };
})();

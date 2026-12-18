'use strict';
// Recording pill: owns the microphone while a session is active, streams
// 100 ms PCM chunks to the main process and draws the level meter.

const api = window.vocalis;
const stage = document.getElementById('stage');
const tally = document.getElementById('tally');
const tag = document.getElementById('tag');
const msg = document.getElementById('msg');
const live = document.getElementById('live');
const retry = document.getElementById('retry');
const canvas = document.getElementById('wave');
const g = canvas.getContext('2d');

const BARS = 22;
const levels = new Array(BARS).fill(0);
let state = 'hidden';
let rec = null; // { id, sounds }
let raf = 0;
let sfx = null;
let retryId = null; // the dictation a problem in the pill can retry
let ink = [243, 239, 231]; // text and wave colour of the current look

// ---------- look ----------
// Settings > Recording pill. Rust checks every colour is #rrggbb first.
const ZOOM = { small: 0.85, normal: 1, large: 1.25 };
function applyLook(look) {
  if (!look) return;
  const css = document.documentElement.style;
  const hex = (v, d) => (/^#[0-9a-f]{6}$/i.test(v || '') ? v : d);
  const fg = hex(look.text, '#f3efe7');
  css.setProperty('--pill-bg', hex(look.background, '#1c1a17'));
  css.setProperty('--pill-fg', fg);
  css.setProperty('--pill-lamp', hex(look.lamp, '#ef5a3f'));
  css.setProperty('--pill-radius', look.shape === 'square' ? '10px' : '22px');
  css.setProperty('--pill-zoom', String(ZOOM[look.size] || 1));
  stage.dataset.pos = look.position === 'top' ? 'top' : 'bottom';
  ink = [1, 3, 5].map((i) => parseInt(fg.slice(i, i + 2), 16));
  lastHit = '';
  requestAnimationFrame(reportHitArea);
}

// ---------- drawing ----------
function draw(t) {
  const w = canvas.width;
  const h = canvas.height;
  g.clearRect(0, 0, w, h);
  const gap = 4;
  const bw = (w - gap * (BARS - 1)) / BARS;
  for (let i = 0; i < BARS; i++) {
    let v;
    if (state === 'processing') {
      // A slow travelling swell while Gemini works.
      v = 0.18 + 0.22 * Math.max(0, Math.sin(t / 260 - i * 0.45));
    } else if (state === 'preview') {
      // A made-up voice, to show the look; nothing is recorded.
      v = 0.2 + 0.55 * Math.abs(Math.sin(t / 180 + i * 0.7) * Math.sin(t / 470 - i * 0.3));
    } else {
      v = Math.max(0.08, levels[i]);
    }
    const bh = Math.max(4, v * h);
    const x = i * (bw + gap);
    const y = (h - bh) / 2;
    g.fillStyle = `rgba(${ink.join(', ')}, ${state === 'processing' ? 0.55 : 0.92})`;
    roundRect(x, y, bw, bh, bw / 2);
  }
  if (state === 'preview') tally.style.transform = `scale(${1 + 0.3 * Math.abs(Math.sin(t / 300))})`;
  raf = state === 'recording' || state === 'processing' || state === 'preview' ? requestAnimationFrame(draw) : 0;
}

function roundRect(x, y, w, h, r) {
  g.beginPath();
  g.moveTo(x + r, y);
  g.arcTo(x + w, y, x + w, y + h, r);
  g.arcTo(x + w, y + h, x, y + h, r);
  g.arcTo(x, y + h, x, y, r);
  g.arcTo(x, y, x + w, y, r);
  g.fill();
}

function pushLevel(rms) {
  // Speech RMS is small; a soft curve makes quiet voices visible.
  const v = Math.min(1, Math.pow(rms * 6, 0.7));
  levels.shift();
  levels.push(v);
  tally.style.transform = `scale(${1 + v * 0.5})`;
}

// Incognito for the recording on screen: nothing of it is kept.
let incog = false;

function setState(next, opts = {}) {
  state = next;
  stage.dataset.state = next;
  if (next === 'recording' || next === 'processing' || next === 'preview') {
    if (!raf) raf = requestAnimationFrame(draw);
  }
  if (next !== 'recording' && next !== 'preview') tally.style.transform = '';
  if (opts.mode !== undefined || opts.handsFree !== undefined) {
    const parts = [];
    if (opts.mode === 'command') parts.push(t('Command'));
    if (opts.handsFree) parts.push(window.icon('lock', 12) + t('Hands-free'));
    if (incog) parts.push(window.icon('eye-off', 12) + t('Incognito'));
    tag.innerHTML = parts.join(' · ');
    requestAnimationFrame(reportHitArea);
  }
  if (next === 'processing') tag.textContent = '';
  if (typeof reportHitArea === 'function') reportHitArea();
}

function showMessage(kind, text, detail, id) {
  const icons = { done: 'check', info: 'info', warning: 'circle-alert', error: 'circle-alert' };
  msg.innerHTML = window.icon(icons[kind] || 'info', 16);
  const span = document.createElement('span');
  span.textContent = text || (kind === 'done' ? t('Inserted') : '');
  msg.appendChild(span);
  if (detail) {
    const why = document.createElement('span');
    why.className = 'why';
    why.textContent = detail;
    msg.appendChild(why);
  }
  msg.title = detail || '';
  // A failed dictation whose recording was kept: Retry right in the pill.
  retryId = id || null;
  retry.hidden = !retryId;
  retry.disabled = false;
  setRetryLabel(t('Retry'));
  setState(kind);
}

function setRetryLabel(text) {
  retry.innerHTML = window.icon('rotate-ccw', 14) + '<span></span>';
  retry.querySelector('span').textContent = text;
}

// ---------- sound cues (quiet, short) ----------
function cue(freq) {
  try {
    sfx = sfx || new AudioContext();
    const o = sfx.createOscillator();
    const v = sfx.createGain();
    o.type = 'sine';
    o.frequency.value = freq;
    v.gain.setValueAtTime(0.0001, sfx.currentTime);
    v.gain.exponentialRampToValueAtTime(0.05, sfx.currentTime + 0.01);
    v.gain.exponentialRampToValueAtTime(0.0001, sfx.currentTime + 0.09);
    o.connect(v).connect(sfx.destination);
    o.start();
    o.stop(sfx.currentTime + 0.1);
  } catch {}
}

// ---------- recording ----------
// The microphone lives in the native core; this page only shows the level,
// the live words and the buttons.
function start({ id, sounds, mode, handsFree, incognito }) {
  rec = { id, sounds };
  incog = !!incognito;
  levels.fill(0);
  live.textContent = '';
  setState('recording', { mode, handsFree });
  if (sounds) cue(740);
}

function stop({ id }) {
  if (!rec || rec.id !== id) return;
  if (rec.sounds) cue(520);
  rec = null;
}

function cancel({ id }) {
  if (rec && rec.id === id) rec = null;
  live.textContent = '';
}

// ---------- buttons ----------
// The window ignores the mouse except over the pill, so it never blocks
// clicks on the app below. Clicking never takes focus from that app.
const pill = document.getElementById('pill');
// The overlay window only exists where something is drawn: the pill (with room
// for its shadow) and the live-text bubble. Everywhere else clicks go straight
// to the app underneath. The size of the look zooms the pill, so the box is
// measured as drawn, without the stage's slide-in.
function box(el, m) {
  const r = el.getBoundingClientRect();
  const tf = getComputedStyle(stage).transform;
  const slide = tf && tf !== 'none' ? new DOMMatrixReadOnly(tf).m42 : 0;
  return { x: r.left - m, y: r.top - slide - m, w: r.width + 2 * m, h: r.height + 2 * m, scale: window.devicePixelRatio || 1 };
}
let lastHit = '';
function reportHitArea() {
  const rects = [];
  if (state !== 'hidden') {
    rects.push(box(pill, 14));
    if (live.textContent && (state === 'recording' || state === 'processing' || state === 'preview')) rects.push(box(live, 2));
  }
  const key = JSON.stringify(rects);
  if (key === lastHit) return;
  lastHit = key;
  api.hitArea(rects).catch(() => {});
}
const hitObserver = new ResizeObserver(reportHitArea);
hitObserver.observe(pill);
hitObserver.observe(live);
stage.addEventListener('transitionend', reportHitArea);
const BTN_ICONS = { cancel: 'x', restart: 'rotate-ccw', done: 'check', dismiss: 'x' };
for (const b of document.querySelectorAll('.pill-btn')) {
  b.innerHTML = window.icon(BTN_ICONS[b.dataset.action], 15);
  b.addEventListener('mousedown', (e) => e.preventDefault());
  b.addEventListener('click', () => api.action(b.dataset.action).catch(() => {}));
}

retry.addEventListener('mousedown', (e) => e.preventDefault());
retry.addEventListener('click', () => {
  if (!retryId) return;
  retry.disabled = true;
  setRetryLabel(t('Retrying…'));
  api.action('retry', retryId).catch(() => {});
});
// Keep a problem on screen while the pointer is on it.
const isProblem = () => state === 'warning' || state === 'error';
pill.addEventListener('mouseenter', () => {
  if (isProblem()) api.action('hold').catch(() => {});
});
pill.addEventListener('mouseleave', () => {
  if (isProblem()) api.action('release').catch(() => {});
});

// ---------- wiring ----------
I18N.load();
api.look().then(applyLook, () => {});
api.onLook(applyLook);
api.onStart(start);
api.onStop(stop);
api.onCancel(cancel);
api.onLevel((rms) => {
  if (state === 'recording') pushLevel(rms);
});
api.onLive((text) => {
  // Keep the newest words visible: show the tail of long transcripts.
  live.textContent = text.length > 180 ? '… ' + text.slice(-180) : text;
});
api.onState((s) => {
  if (s.state === 'hidden') {
    setState('hidden');
    live.textContent = '';
  } else if (s.state === 'recording' || s.state === 'processing') {
    setState(s.state, s);
  } else if (s.state === 'preview') {
    levels.fill(0);
    setState('preview');
    tag.textContent = t('Preview');
    live.textContent = t('Your words show here while you speak.');
    requestAnimationFrame(reportHitArea);
  } else {
    showMessage(s.state, tm(s.message), tm(s.detail), s.retryId);
  }
});

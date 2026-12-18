'use strict';
/* Vocalis settings window. Plain DOM, no framework. All user data is set
   with textContent; innerHTML is used only for our own static icon markup. */

const api = window.vocalis;
const $view = document.getElementById('view');
const $nav = document.getElementById('nav');
const $scroll = document.getElementById('scroll');

let S = null; // app state from main
let current = 'home';
let modelLists = null;

// ---------- tiny DOM helper ----------
function h(tag, props, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (v == null || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k === 'text') el.textContent = v;
    else if (k === 'html') el.innerHTML = v; // static markup only
    else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'value') el.value = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const kid of kids.flat()) {
    if (kid == null || kid === false) continue;
    el.append(kid instanceof Node ? kid : document.createTextNode(String(kid)));
  }
  return el;
}
const ic = (name, size) => h('span', { class: 'ic', html: window.icon(name, size) });

/** Dates in the app language. */
const dateLocale = () => (I18N.lang === 'bn' ? 'bn-BD' : 'en-GB');

const KEY_LABEL = { Meta: 'Win', Ctrl: 'Ctrl', Alt: 'Alt', Shift: 'Shift', Space: 'Space', Escape: 'Esc' };
const keycaps = (combo) => h('span', { class: 'keys' }, (combo || []).map((k) => h('kbd', { class: 'key', text: KEY_LABEL[k] || k })));
const comboText = (combo) => (combo || []).map((k) => KEY_LABEL[k] || k).join(' + ');

let noteTimer;
function note(text) {
  const n = document.getElementById('note');
  n.textContent = text;
  n.dataset.show = 'true';
  clearTimeout(noteTimer);
  noteTimer = setTimeout(() => (n.dataset.show = 'false'), 2200);
}

// In-app question, centred over the window with the page dimmed behind it.
// Resolves true for the main button; false for Cancel, Esc or a click
// outside. With cancel: null it only informs.
function ask({ title, text, ok = t('OK'), cancel = t('Cancel'), danger = false }) {
  return new Promise((resolve) => {
    const okBtn = h('button', { class: `btn ${danger ? 'danger-solid' : 'primary'}`, type: 'button', text: ok });
    const cancelBtn = cancel ? h('button', { class: 'btn', type: 'button', text: cancel }) : null;
    const d = h(
      'dialog',
      { class: 'ask', 'aria-labelledby': 'ask-title', 'aria-describedby': text ? 'ask-text' : null },
      h(
        'div',
        { class: 'ask-body' },
        h('h2', { class: 'ask-title', id: 'ask-title', text: title }),
        text ? h('p', { class: 'ask-text', id: 'ask-text', text }) : null,
        h('div', { class: 'ask-actions' }, cancelBtn, okBtn)
      )
    );
    let answer = false;
    okBtn.addEventListener('click', () => {
      answer = true;
      d.close();
    });
    cancelBtn?.addEventListener('click', () => d.close());
    d.addEventListener('click', (e) => e.target === d && d.close());
    d.addEventListener('close', () => {
      d.remove();
      resolve(answer);
    });
    document.body.append(d);
    d.showModal();
    // A destructive question starts on Cancel, so Enter never deletes.
    (danger && cancelBtn ? cancelBtn : okBtn).focus();
  });
}

// A question with several answers; resolves to the chosen value, or null.
function choose({ title, text, options }) {
  return new Promise((resolve) => {
    let answer = null;
    const buttons = options.map(([value, label], i) => {
      const b = h('button', { class: `btn ${i === 0 ? 'primary' : ''}`, type: 'button', text: label });
      b.addEventListener('click', () => {
        answer = value;
        d.close();
      });
      return b;
    });
    const cancelBtn = h('button', { class: 'btn', type: 'button', text: t('Cancel') });
    const d = h(
      'dialog',
      { class: 'ask', 'aria-labelledby': 'ask-title', 'aria-describedby': text ? 'ask-text' : null },
      h('div', { class: 'ask-body' }, h('h2', { class: 'ask-title', id: 'ask-title', text: title }), text ? h('p', { class: 'ask-text', id: 'ask-text', text }) : null, h('div', { class: 'ask-actions wrap' }, cancelBtn, ...buttons))
    );
    cancelBtn.addEventListener('click', () => d.close());
    d.addEventListener('click', (e) => e.target === d && d.close());
    d.addEventListener('close', () => {
      d.remove();
      resolve(answer);
    });
    document.body.append(d);
    d.showModal();
    buttons[0].focus();
  });
}

async function save(partial) {
  S.settings = await api.saveSettings(partial);
  renderChrome();
  return S.settings;
}

function debounce(fn, ms) {
  let t;
  return (...a) => {
    clearTimeout(t);
    t = setTimeout(() => fn(...a), ms);
  };
}

// ---------- formatting ----------
const nf = new Intl.NumberFormat('en-US');
function fmtDuration(ms) {
  const min = Math.round(ms / 60000);
  if (min < 60) return { v: String(min), u: t('min') };
  const hh = Math.floor(min / 60);
  return { v: `${hh}:${String(min % 60).padStart(2, '0')}`, u: t('h') };
}
function fmtClock(ts) {
  const d = new Date(ts);
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}
function fmtDay(ts) {
  const d = new Date(ts);
  const today = new Date();
  const y = new Date();
  y.setDate(today.getDate() - 1);
  if (d.toDateString() === today.toDateString()) return t('Today');
  if (d.toDateString() === y.toDateString()) return t('Yesterday');
  return d.toLocaleDateString(dateLocale(), { weekday: 'short', day: 'numeric', month: 'short', year: d.getFullYear() === today.getFullYear() ? undefined : 'numeric' });
}
function fmtSecs(ms) {
  const s = Math.max(1, Math.round(ms / 1000));
  return s < 60 ? `0:${String(s).padStart(2, '0')}` : `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

// ---------- chrome ----------
const VIEWS = [
  ['home', tl('Overview'), 'house'],
  ['history', tl('History'), 'history'],
  ['files', tl('Transcribe a file'), 'file-audio'],
  ['dictionary', tl('Dictionary'), 'book-open'],
  ['memory', tl('Memory'), 'notebook-pen'],
  ['snippets', tl('Snippets'), 'quote'],
  ['styles', tl('Modes'), 'app-window'],
  ['settings', tl('Settings'), 'sliders-horizontal'],
  ['about', tl('About'), 'info'],
];

/** How many words are suggested for the dictionary (see dictionary()). */
function suggestedWords() {
  return Math.min(8, (S.settings.wordFixes || []).filter((f) => f.seen >= 2).length);
}

function renderChrome() {
  $nav.replaceChildren(
    ...VIEWS.map(([id, label, iconName]) =>
      h(
        'button',
        { class: 'nav-item', type: 'button', 'aria-current': id === current || (id === 'settings' && current === 'lab') ? 'page' : null, onclick: () => go(id) },
        ic(iconName, 16),
        h('span', { text: t(label) }),
        id === 'history' && S.failedCount ? h('span', { class: 'count', text: String(S.failedCount), title: t('Failed dictations') }) : null,
        id === 'dictionary' && suggestedWords() ? h('span', { class: 'count', text: String(suggestedWords()), title: t('Suggested words') }) : null
      )
    )
  );
  const st = document.getElementById('status');
  let s = S.status;
  let text = t('Hold {keys} to dictate', { keys: comboText(S.settings.hotkeys.dictate) });
  if (!S.hasKey) [s, text] = ['nokey', t('Add an API key to start')];
  else if (S.settings.paused) [s, text] = ['paused', t('Paused')];
  else if (S.status === 'recording') text = t('Listening');
  else if (S.status === 'processing') text = t('Writing');
  st.dataset.s = s;
  st.querySelector('.status-text').textContent = text;
  const pause = document.getElementById('pause');
  pause.replaceChildren(ic(S.settings.paused ? 'play' : 'pause', 14), h('span', { text: S.settings.paused ? t('Resume') : t('Pause') }));
  pause.onclick = () => save({ paused: !S.settings.paused });
  const incog = document.getElementById('incognito');
  incog.replaceChildren(ic(S.incognito ? 'eye-off' : 'eye', 14), h('span', { text: S.incognito ? t('Incognito on') : t('Incognito') }));
  incog.setAttribute('aria-pressed', String(!!S.incognito));
  incog.title = t('Incognito: nothing about your dictations is kept on this PC (no History, recordings, stats or learning) until you turn it off or quit Vocalis. Gemini still gets the recording to write it.');
  incog.onclick = async () => {
    S.incognito = await api.incognito(!S.incognito);
    renderChrome();
  };
  document.body.classList.toggle('incognito', !!S.incognito);
}

function go(id) {
  current = id;
  renderChrome();
  render();
  $scroll.scrollTop = 0;
}

/** Draws the current page. `quiet` keeps the scroll position and skips the
 *  entrance animation: for updates of the page already on screen. */
function render(quiet = false) {
  const fn = { home, history, files, dictionary, memory, snippets, styles, settings, about, lab }[current];
  const scroller = document.getElementById('scroll');
  const top = scroller.scrollTop;
  // replaceChildren turns null into the text "null": leave empty parts out.
  $view.replaceChildren(...[].concat(fn()).filter((x) => x != null && x !== false));
  if (quiet) {
    scroller.scrollTop = top;
    return;
  }
  // Restart the entrance animation.
  $view.style.animation = 'none';
  void $view.offsetWidth;
  $view.style.animation = '';
}

/** Deletes the item behind a row's button: saves, closes the row smoothly,
 *  then redraws quietly. The page keeps its height meanwhile, so rows below
 *  move up rather than the page above moving down. */
async function removeRow(btn, saveFn) {
  const row = btn.closest('.row, .entry') || btn.parentElement;
  btn.disabled = true;
  $view.style.minHeight = `${$view.offsetHeight}px`;
  try {
    await saveFn();
    await collapseRow(row);
    render(true);
  } finally {
    $view.style.minHeight = '';
  }
}

const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');

/** Closes a row smoothly, then removes it, so the rows below move up into its place. */
async function collapseRow(row) {
  if (!reduceMotion.matches) {
    const { height } = row.getBoundingClientRect();
    row.style.overflow = 'hidden';
    const anim = row.animate(
      [
        { height: `${height}px`, opacity: 1 },
        { height: `${height}px`, opacity: 0, offset: 0.4 },
        { height: '0px', opacity: 0, paddingTop: '0px', paddingBottom: '0px' },
      ],
      { duration: 260, easing: 'cubic-bezier(0.2, 0, 0, 1)', fill: 'forwards' }
    );
    await anim.finished.catch(() => {});
  }
  const card = row.parentElement;
  row.remove();
  // A History day with no rows left loses its heading too.
  if (card?.classList.contains('rows') && !card.children.length && card.previousElementSibling?.classList.contains('day')) {
    card.previousElementSibling.remove();
    card.remove();
  }
}

function pageHead(title, lede, right) {
  return h('div', { class: 'page-head' }, h('div', {}, h('h1', { text: title }), lede ? h('p', { class: 'lede', text: lede }) : null), right || null);
}

// ---------- shared: API key form ----------
// After a provider's key page is opened: when Vocalis is in front again, a
// key copied there fills the empty key box by itself. The app hands over the
// clipboard only when it has the shape of that provider's key.
let keyWatch = null;
function openKeyPage(provider, url) {
  keyWatch = { provider, until: Date.now() + 15 * 60 * 1000 };
  api.openExternal(url);
}
window.addEventListener('focus', async () => {
  const w = keyWatch;
  if (!w || Date.now() > w.until) return;
  const box = document.querySelector(`input[data-key-for="${w.provider}"]`);
  if (!box || box.value) return;
  const key = await api.keyOnClipboard(w.provider).catch(() => null);
  if (!key || box.value) return;
  keyWatch = null;
  box.value = key;
  box.focus();
  note(t('Key pasted from the clipboard. Press Save key to check it.'));
});

function keyForm(onDone, extra = false) {
  const input = h('input', { class: 'input', type: 'password', placeholder: t('Paste your API key'), autocomplete: 'off', spellcheck: 'false', 'data-key-for': 'gemini' });
  const err = h('p', { class: 'error-text' });
  const label = extra ? t('Add key') : t('Save key');
  const btn = h('button', { class: 'btn primary', type: 'button', text: label });
  const toggle = h('button', { class: 'ghost icon-btn', type: 'button', 'aria-label': t('Show key'), html: window.icon('eye', 16) });
  toggle.onclick = () => {
    const show = input.type === 'password';
    input.type = show ? 'text' : 'password';
    toggle.innerHTML = window.icon(show ? 'eye-off' : 'eye', 16);
  };
  const submit = async () => {
    err.textContent = '';
    btn.disabled = true;
    btn.textContent = t('Checking');
    const r = await api.setKey(input.value, extra);
    btn.disabled = false;
    btn.textContent = label;
    if (!r.ok) {
      err.textContent = tm(r.error);
      return;
    }
    input.value = '';
    S.hasKey = true;
    S.keyHint = r.keyHint;
    if (r.keys) S.keys = r.keys;
    modelLists = r.models;
    note(extra ? t('Key added and verified') : t('Key saved and verified'));
    renderChrome();
    onDone && onDone();
  };
  btn.onclick = submit;
  input.addEventListener('keydown', (e) => e.key === 'Enter' && submit());
  return h('div', {}, h('div', { class: 'field-row' }, input, toggle, btn), err);
}

// ---------- Overview ----------
function home() {
  const hk = S.settings.hotkeys;
  const st = S.stats;
  const speakingMin = st.speakingMs / 60000;
  const wpm = speakingMin > 0.2 ? Math.round(st.words / speakingMin) : 0;
  const savedMs = Math.max(0, (st.words / 40) * 60000 - st.speakingMs);
  const saved = fmtDuration(savedMs);

  const out = [pageHead(t('Overview'), S.hasKey ? t('Vocalis is running in the tray. Put the cursor anywhere, hold {keys} and speak.', { keys: comboText(hk.dictate) }) : t('Two steps and you can dictate into any app.'))];

  if (S.hasKey && !S.settings.languages.length) {
    out.push(
      h(
        'div',
        { class: 'card nudge' },
        ic('languages', 18),
        h('div', {}, h('strong', { text: t('Which languages do you speak?') }), h('p', { text: t('Tell Vocalis, and it stops mixing up languages that sound alike, such as Bengali and Hindi.') })),
        h('button', { class: 'btn', type: 'button', text: t('Choose'), onclick: () => goSettings(t('Language')) })
      )
    );
  }

  if (!S.hasKey) {
    out.push(
      h(
        'div',
        { class: 'card setup' },
        h(
          'div',
          { class: 'step' },
          h('span', { class: 'step-n', text: '1' }),
          h(
            'div',
            {},
            h('p', { class: 'row-title', text: t('Create a free Gemini API key') }),
            h('p', { class: 'row-sub', text: t('Sign in to Google AI Studio and create a key. The free tier needs no card.') }),
            h('button', { class: 'btn', type: 'button', onclick: () => openKeyPage('gemini', 'https://aistudio.google.com/apikey') }, h('span', { text: t('Open Google AI Studio') }), ic('arrow-up-right', 14))
          )
        ),
        h(
          'div',
          { class: 'step' },
          h('span', { class: 'step-n', text: '2' }),
          h(
            'div',
            {},
            h('p', { class: 'row-title', text: t('Paste it here') }),
            h('p', { class: 'row-sub', text: t('It is encrypted with your Windows account and only ever sent to Google.') }),
            keyForm(() => render())
          )
        )
      )
    );
  }

  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Shortcuts') }), h('button', { class: 'link hint', type: 'button', text: t('Change'), onclick: () => goSettings(t('Shortcuts')) })),
      h(
        'div',
        { class: 'card rows shortcuts' },
        shortcutRow(t('Hold to dictate, release to insert'), hk.dictate),
        shortcutRow(t('Hands-free: double-tap, then press once to stop'), hk.dictate, true),
        shortcutRow(t('Hands-free, the other way: add Space while holding'), hk.handsFree),
        shortcutRow(t('Command: select text, hold and say what to change'), hk.command),
        shortcutRow(t('Cancel while recording'), ['Escape'])
      )
    )
  );

  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Since {date}', { date: new Date(st.since).toLocaleDateString(dateLocale(), { day: 'numeric', month: 'long', year: 'numeric' }) }) })),
      h(
        'div',
        { class: 'stats' },
        stat(t('Words dictated'), nf.format(st.words), '', true),
        stat(t('Dictations'), nf.format(st.sessions)),
        stat(t('Speaking speed'), wpm ? String(wpm) : '–', wpm ? 'wpm' : ''),
        stat(t('Saved vs typing'), saved.v, saved.u)
      ),
      h('p', { class: 'hint gap-top', text: t('Time saved compares your speaking time with typing at 40 words per minute.') })
    )
  );

  const recent = h('div', { class: 'card rows' }, h('div', { class: 'empty', text: t('Loading') }));
  out.push(h('section', { class: 'section' }, h('div', { class: 'section-head' }, h('h2', { text: t('Recent') }), h('button', { class: 'link hint', type: 'button', text: t('All history'), onclick: () => go('history') })), recent));
  if (historyLocked()) recent.replaceChildren(h('div', { class: 'empty' }, h('strong', { text: t('History is locked') }), h('button', { class: 'link', type: 'button', text: t('Unlock'), onclick: () => go('history') })));
  else api.history('').then((items) => {
    const top = items.slice(0, 5);
    if (!top.length) {
      recent.replaceChildren(h('div', { class: 'empty' }, h('strong', { text: t('Nothing yet') }), t('Your dictations will show up here. Try it in any text field: hold {keys} and talk.', { keys: comboText(hk.dictate) })));
    } else recent.replaceChildren(...top.map(entryRow));
  });
  return out;
}

function shortcutRow(label, combo, twice) {
  return h(
    'div',
    { class: 'row' },
    h('div', { class: 'row-body row-title', text: label }),
    twice ? h('span', { class: 'keys' }, keycaps(combo), h('span', { class: 'hint', text: 'twice' })) : keycaps(combo)
  );
}
function stat(label, value, unit, lead) {
  return h('div', { class: 'card stat' + (lead ? ' lead' : '') }, h('div', { class: 'label', text: label }), h('div', { class: 'value' }, value, unit ? h('span', { class: 'unit', text: unit }) : null));
}

// ---------- Playback ----------
// One recording plays at a time. Recordings are 16 kHz mono 16-bit PCM; Web
// Audio plays them straight from memory, so no file or media URL is needed.
const player = { ctx: null, source: null, id: null, btn: null };

function setPlayIcon(btn, playing) {
  if (!btn) return;
  const label = playing ? t('Stop') : t('Play the recording');
  btn.innerHTML = window.icon(playing ? 'pause' : 'play', 16);
  btn.title = label;
  btn.setAttribute('aria-label', label);
  btn.setAttribute('aria-pressed', String(playing));
  btn.classList.toggle('playing', playing);
}

function stopPlayback() {
  const src = player.source;
  player.source = null;
  player.id = null;
  setPlayIcon(player.btn, false);
  player.btn = null;
  if (src) {
    src.onended = null;
    try {
      src.stop();
    } catch {}
  }
}

async function togglePlayback(e, btn) {
  if (player.id === e.id) {
    stopPlayback();
    return;
  }
  stopPlayback();
  player.id = e.id;
  player.btn = btn;
  setPlayIcon(btn, true);
  let bytes;
  try {
    bytes = await api.historyAudio(e.id);
  } catch (err) {
    if (player.id === e.id) stopPlayback();
    note(String(err || t('The recording for this dictation was not kept')));
    return;
  }
  if (player.id !== e.id) return; // another row was pressed meanwhile
  const raw = bytes instanceof ArrayBuffer ? bytes : new Uint8Array(bytes).buffer;
  const pcm = new Int16Array(raw, 0, raw.byteLength >> 1);
  if (!pcm.length) {
    stopPlayback();
    note(t('This recording is empty'));
    return;
  }
  player.ctx ||= new AudioContext();
  if (player.ctx.state === 'suspended') await player.ctx.resume();
  const buf = player.ctx.createBuffer(1, pcm.length, 16000);
  const ch = buf.getChannelData(0);
  for (let i = 0; i < pcm.length; i++) ch[i] = pcm[i] / 32768;
  const src = player.ctx.createBufferSource();
  src.buffer = buf;
  src.connect(player.ctx.destination);
  src.onended = () => {
    if (player.source === src) stopPlayback();
  };
  player.source = src;
  src.start();
}

function playButton(e) {
  const btn = h('button', { class: 'ghost icon-btn play-btn', type: 'button' });
  const playing = player.id === e.id;
  setPlayIcon(btn, playing);
  if (playing) player.btn = btn; // the list was redrawn while it plays
  btn.onclick = () => togglePlayback(e, btn);
  return btn;
}

// ---------- History ----------
let historyFilter = 'all';
let historyQuery = '';

function entryRow(e) {
  const failed = e.status === 'failed';
  const partial = e.status === 'partial';
  const body = failed ? e.raw || t('No transcript') : e.text;
  const meta = h(
    'div',
    { class: 'meta' },
    e.pinned ? h('span', { class: 'tag', text: t('Pinned') }) : null,
    e.mode === 'command' ? h('span', { class: 'tag', text: t('Command') }) : null,
    failed ? h('span', { class: 'tag fail', text: t('Failed') }) : null,
    partial ? h('span', { class: 'tag', text: t('Raw transcript') }) : null,
    e.app ? h('span', { text: e.app }) : null,
    e.words ? h('span', { class: 'mono', text: t('{n} words', { n: e.words }) }) : null,
    e.durationMs ? h('span', { class: 'mono', text: fmtSecs(e.durationMs) }) : null
  );
  const err = (failed || partial) && e.error ? h('div', { class: 'meta err', text: tm(e.error) }) : null;

  const actions = h('div', { class: 'actions' });
  if ((failed || partial) && e.hasAudio) {
    const rb = h('button', { class: 'btn retry-btn', type: 'button' }, ic('rotate-ccw', 14), h('span', { text: t('Retry') }));
    rb.onclick = async () => {
      rb.disabled = true;
      rb.lastChild.textContent = t('Retrying');
      const r = await api.retryHistory(e.id);
      if (r.ok) note(t('Inserted at your cursor'));
      else {
        note(tm(r.error) || t('Retry failed'));
        rb.disabled = false;
        rb.lastChild.textContent = t('Retry');
      }
    };
    actions.append(rb);
  }
  const textEl = h('div', { class: 'text' + (failed ? ' muted' : ''), text: body });
  if (e.hasAudio) actions.append(playButton(e));
  if (!failed && e.text)
    actions.append(
      h('button', {
        class: 'ghost icon-btn',
        type: 'button',
        title: t('Fix the text'),
        'aria-label': t('Fix the text'),
        html: window.icon('pencil', 16),
        onclick: () => startFix(e, textEl),
      })
    );
  const mid = h('div', {}, textEl, meta, err);
  if (!failed && e.text && e.hasAudio && S.hasKey)
    actions.append(
      h('button', {
        class: 'ghost icon-btn',
        type: 'button',
        title: t('Run again with another style or model'),
        'aria-label': t('Run again with another style or model'),
        html: window.icon('git-compare', 16),
        onclick: () => startRerun(e, mid),
      })
    );
  const pin = h('button', {
    class: 'ghost icon-btn',
    type: 'button',
    'aria-pressed': String(!!e.pinned),
    title: e.pinned ? t('Unpin') : t('Pin: keep it when old history is removed'),
    'aria-label': e.pinned ? t('Unpin') : t('Pin'),
    html: window.icon(e.pinned ? 'pin-off' : 'pin', 16),
    onclick: async () => {
      pin.disabled = true;
      const ok = await api.historyPin(e.id, !e.pinned).catch(() => false);
      pin.disabled = false;
      if (!ok) return;
      e.pinned = !e.pinned;
      note(e.pinned ? t('Pinned') : t('Unpinned'));
      if (current === 'history') historyReload?.();
      else if (current === 'home' && !editing()) render(true);
    },
  });
  actions.append(pin);
  if (!failed && e.text) actions.append(h('button', { class: 'ghost icon-btn', type: 'button', title: t('Copy'), 'aria-label': t('Copy'), html: window.icon('copy', 16), onclick: () => api.copy(e.text).then(() => note(t('Copied'))) }));
  actions.append(
    h('button', {
      class: 'ghost icon-btn',
      type: 'button',
      title: t('Delete'),
      'aria-label': t('Delete'),
      html: window.icon('trash-2', 16),
      onclick: async (ev) => {
        const btn = ev.currentTarget;
        const sure = await ask({
          title: t('Delete this dictation?'),
          text: e.hasAudio ? t('It and its recording are deleted from this PC. This can’t be undone.') : t('It is deleted from this PC. This can’t be undone.'),
          ok: t('Delete'),
          danger: true,
        });
        if (!sure) return;
        btn.disabled = true;
        if (player.id === e.id) stopPlayback();
        await api.deleteHistory(e.id);
        // Hold the page height while the row closes: near the bottom a shorter
        // page would scroll everything above down instead of moving rows up.
        $view.style.minHeight = `${$view.offsetHeight}px`;
        try {
          await collapseRow(row);
          // Counters and the Recent list catch up without redrawing the page.
          S = await api.state();
          renderChrome();
          if (current === 'home' && !editing()) render(true);
          else if (current === 'history' && !document.querySelector('#view .entry')) historyReload?.();
        } finally {
          $view.style.minHeight = '';
        }
      },
    })
  );

  const row = h('div', { class: 'entry', 'data-id': e.id, 'data-status': e.status || 'ok' }, h('span', { class: 'time', text: fmtClock(e.ts) }), mid, actions);
  return row;
}

/** Inline editor for a dictation. Changed words are learned as corrections. */
function startFix(e, textEl) {
  if (textEl.nextElementSibling?.classList.contains('fix')) return;
  const ta = h('textarea', { class: 'textarea', 'aria-label': t('Corrected text'), maxlength: '100000' });
  ta.value = e.text;
  const saveBtn = h('button', { class: 'btn primary', type: 'button' }, ic('check', 16), h('span', { text: t('Save fix') }));
  const cancel = h('button', { class: 'btn', type: 'button', text: t('Cancel') });
  const box = h(
    'div',
    { class: 'fix' },
    ta,
    h('p', { class: 'hint', text: S.settings.learnFromEdits ? t('Change the words that came out wrong. Vocalis remembers each change and fixes it by itself next time.') : t('Learning from fixes is off in Memory.') }),
    h('div', { class: 'field-row end' }, cancel, saveBtn)
  );
  textEl.hidden = true;
  textEl.after(box);
  ta.focus();
  ta.setSelectionRange(ta.value.length, ta.value.length);
  const close = () => {
    box.remove();
    textEl.hidden = false;
    // Dictations that arrived while the editor was open show up now.
    if (listStale) refreshList();
  };
  cancel.onclick = close;
  ta.addEventListener('keydown', (ev) => {
    if (ev.key === 'Escape') close();
    if (ev.key === 'Enter' && (ev.ctrlKey || ev.metaKey)) saveBtn.click();
  });
  saveBtn.onclick = async () => {
    saveBtn.disabled = true;
    const r = await api.editHistory(e.id, ta.value);
    if (!r.ok) {
      note(tm(r.error) || t('Could not save'));
      saveBtn.disabled = false;
      return;
    }
    S.settings = r.settings;
    if (r.learned.length) {
      const first = r.learned[0];
      note(r.learned.length > 1 ? t('Remembered: {from} → {to} and {n} more', { from: first.from, to: first.to, n: r.learned.length - 1 }) : t('Remembered: {from} → {to}', { from: first.from, to: first.to }));
    } else note(t('Saved'));
    box.remove();
    textEl.hidden = false;
    refreshList();
  };
}

/** True while a dictation's text is being fixed: redrawing would lose it. */
function editing() {
  return !!document.querySelector('#view .fix');
}

let listStale = false;
/** Shows the current dictations on Overview or History without moving the page.
 *  Waits while a fix is being typed. */
function refreshList() {
  if (editing()) {
    listStale = true;
    return;
  }
  listStale = false;
  if (current === 'history') historyReload?.();
  else if (current === 'home') render(true);
}

/** The first dictation row visible at the top of the page, and where it is. */
function topRow() {
  const scroller = document.getElementById('scroll');
  if (scroller.scrollTop <= 0) return null;
  const top = scroller.getBoundingClientRect().top;
  for (const row of document.querySelectorAll('#view .entry')) {
    const r = row.getBoundingClientRect();
    if (r.bottom > top) return { id: row.dataset.id, offset: r.top - top };
  }
  return null;
}

/** Scrolls so `anchor` (from topRow) is where it was before a redraw. */
function keepRow(anchor) {
  if (!anchor) return;
  const row = [...document.querySelectorAll('#view .entry')].find((x) => x.dataset.id === anchor.id);
  if (!row) return;
  const scroller = document.getElementById('scroll');
  scroller.scrollTop += row.getBoundingClientRect().top - scroller.getBoundingClientRect().top - anchor.offset;
}

// History behind Windows Hello: a card to unlock it.
function historyLocked() {
  return !!S.settings.historyLock && !S.historyOpen;
}

function lockedCard() {
  const note = h('p', { class: 'hint', role: 'alert' });
  return h(
    'div',
    { class: 'card empty' },
    ic('lock', 20),
    h('strong', { text: t('History is locked') }),
    t('Unlock it with Windows Hello: your face, fingerprint or PIN.'),
    h(
      'button',
      {
        class: 'btn primary gap-top',
        type: 'button',
        onclick: async () => {
          note.textContent = '';
          const r = await api.historyUnlock().catch((e) => ({ ok: false, error: String(e) }));
          if (r.ok) {
            S.historyOpen = true;
            render(true);
          } else if (r.error !== 'Cancelled') note.textContent = tm(r.error);
        },
      },
      t('Unlock')
    ),
    note
  );
}

function history() {
  if (historyLocked()) return [pageHead(t('History'), t('Stored on this PC and encrypted with your Windows account. Retry runs a saved recording again and types the result where your cursor was.')), lockedCard()];
  const list = h('div', {});
  const insights = insightsCard();
  const load = async () => {
    let items = await api.history(historyQuery, historyFilter === 'pinned').catch(() => null);
    if (!items) {
      // Locked again: the 15 minutes passed.
      S.historyOpen = false;
      render(true);
      return;
    }
    if (historyFilter === 'failed') items = items.filter((x) => x.status !== 'ok');
    insights.reload();
    if (!items.length) {
      list.replaceChildren(
        h(
          'div',
          { class: 'card empty' },
          h('strong', { text: historyQuery ? t('No matches') : historyFilter === 'failed' ? t('No failed dictations') : historyFilter === 'pinned' ? t('Nothing pinned') : t('No history yet') }),
          historyQuery ? t('Try another word.') : historyFilter === 'pinned' ? t('Pin a dictation to keep it when old history is removed.') : S.settings.historyEnabled ? t('Everything you dictate is kept here, encrypted on this PC.') : t('History is off. Failed dictations are still kept so you can retry them.')
        )
      );
      return;
    }
    const groups = [];
    let day = null;
    for (const it of items) {
      const d = fmtDay(it.ts);
      if (d !== day) {
        day = d;
        groups.push(h('div', { class: 'day', text: d }));
        groups.push(h('div', { class: 'card rows' }));
      }
      groups[groups.length - 1].append(entryRow(it));
    }
    // New dictations go on top: keep the row being read in its place.
    const anchor = list.isConnected ? topRow() : null;
    list.replaceChildren(...groups);
    keepRow(anchor);
  };
  historyReload = load;

  const search = h('input', { class: 'input', type: 'search', placeholder: t('Search'), value: historyQuery });
  search.addEventListener(
    'input',
    debounce(() => {
      historyQuery = search.value;
      load();
    }, 150)
  );
  const seg = h(
    'div',
    { class: 'seg', role: 'group', 'aria-label': t('Filter') },
    ...[
      ['all', t('All')],
      ['failed', t('Needs retry')],
      ['pinned', t('Pinned')],
    ].map(([id, label]) =>
      h('button', {
        type: 'button',
        'aria-pressed': String(historyFilter === id),
        text: label,
        onclick: () => {
          historyFilter = id;
          render(true);
        },
      })
    )
  );
  const clear = h('button', {
    class: 'btn danger',
    type: 'button',
    text: t('Clear history'),
    onclick: async () => {
      const sure = await ask({
        title: t('Clear all history?'),
        text: t('Every dictation and saved recording on this PC is deleted. This can’t be undone.'),
        ok: t('Clear history'),
        danger: true,
      });
      if (!sure) return;
      await api.clearHistory();
      refreshState(true);
    },
  });
  const exportBtn = h('button', {
    class: 'btn',
    type: 'button',
    text: t('Export'),
    title: t('Save every dictation as a file in a folder you choose (not encrypted)'),
    onclick: async () => {
      const format = await choose({
        title: t('Export history'),
        text: t('Every dictation goes into one file in a folder you choose. The file is not encrypted.'),
        options: [
          ['md', t('Markdown')],
          ['json', t('JSON')],
          ['srt', t('Subtitles (SRT)')],
        ],
      });
      if (!format) return;
      let path;
      try {
        path = await api.exportHistory(format);
      } catch (e) {
        await ask({ title: t('History wasn’t exported'), text: String(e), cancel: null });
        return;
      }
      if (!path) return; // cancelled
      const show = await ask({ title: t('History exported'), text: path, ok: t('Show in folder'), cancel: t('Close') });
      if (show) api.showExport();
    },
  });
  load();
  return [
    pageHead(t('History'), t('Stored on this PC and encrypted with your Windows account. Retry runs a saved recording again and types the result where your cursor was.'), h('div', { class: 'head-actions' }, exportBtn, clear)),
    insights.el,
    h('div', { class: 'toolbar' }, h('div', { class: 'search' }, ic('search', 16), search), seg),
    list,
  ];
}
let historyReload = null;
let insightsOpen = false;

// History > Insights: words per day for the last 30 days and the top apps.
function insightsCard() {
  const summary = h('summary', {}, h('span', { class: 'ins-title', text: t('Last 30 days') }), h('span', { class: 'ins-sum mono' }));
  const body = h('div', { class: 'ins-body' });
  const el = h('details', { class: 'card insights' }, summary, body);
  el.open = insightsOpen;
  el.addEventListener('toggle', () => (insightsOpen = el.open));
  const reload = async () => {
    const v = await api.historyInsights().catch(() => null);
    if (!v) return;
    const nf = new Intl.NumberFormat(dateLocale());
    summary.lastChild.textContent = t('{n} words', { n: nf.format(v.totalWords) });
    const max = Math.max(1, ...v.days.map((d) => d.words));
    const dayName = (d) => new Date(`${d.date}T12:00:00`).toLocaleDateString(dateLocale(), { weekday: 'short', day: 'numeric', month: 'short' });
    const busiest = v.days.reduce((a, d) => (d.words > a.words ? d : a), v.days[0]);
    const bars = h(
      'div',
      { class: 'bars', role: 'img', 'aria-label': t('Words per day, {from} to {to}', { from: dayName(v.days[0]), to: dayName(v.days[v.days.length - 1]) }) },
      ...v.days.map((d) => {
        const b = h('div', { class: 'bar' + (d.words ? '' : ' none'), title: `${dayName(d)}: ${t('{n} words', { n: nf.format(d.words) })}` });
        b.style.height = `${d.words ? Math.max(4, Math.round((d.words / max) * 100)) : 2}%`;
        return b;
      })
    );
    const facts = h(
      'div',
      { class: 'stats ins-stats' },
      stat(t('Words dictated'), nf.format(v.totalWords)),
      stat(t('Dictations'), nf.format(v.dictations)),
      stat(t('Busiest day'), busiest.words ? dayName(busiest) : '–')
    );
    const apps = v.apps.length
      ? h('div', { class: 'ins-apps' }, h('div', { class: 'label', text: t('Top apps') }), ...v.apps.map((a) => h('div', { class: 'ins-app' }, h('span', { text: a.app }), h('span', { class: 'mono', text: nf.format(a.words) }))))
      : null;
    body.replaceChildren(bars, facts, apps);
  };
  return { el, reload };
}

// ---------- Transcribe a file ----------
let fileReload = null;
let fileProgressSink = null;
let localProgressSink = null;
let fileDragSink = null;
let fileNote = '';
let fileTimes = false;
let fileSpeakers = false;

function fmtBytes(n) {
  const nf = new Intl.NumberFormat(dateLocale(), { maximumFractionDigits: 1 });
  if (n >= 1e9) return `${nf.format(n / 1e9)} GB`;
  if (n >= 1e6) return `${nf.format(n / 1e6)} MB`;
  return `${nf.format(Math.max(1, Math.round(n / 1e3)))} KB`;
}

function fileStepText(p) {
  if (!p || !p.step) return t('Starting');
  if (p.step === 'upload') return t('Uploading the file: {pct}%', { pct: p.total ? Math.floor((p.done / p.total) * 100) : 0 });
  if (p.step === 'prepare') return t('Gemini is getting the file ready');
  return p.part > 1 ? t('Gemini is writing the transcript, part {n}', { n: p.part }) : t('Gemini is writing the transcript');
}

function files() {
  const body = h('div', { class: 'files' });
  const draw = async () => {
    const v = await api.fileState();
    const parts = [];
    if (!S.hasKey) {
      parts.push(h('div', { class: 'card nudge' }, ic('key-round', 18), h('div', {}, h('strong', { text: t('Add your Gemini API key first') }), h('p', { text: t('Files are transcribed by Gemini with your own key.') })), h('button', { class: 'btn', type: 'button', text: t('Settings'), onclick: () => goSettings('Gemini') })));
    }
    // The drop area, or the chosen file.
    const choose = h('button', {
      class: 'btn' + (v.file ? '' : ' primary'),
      type: 'button',
      text: v.file ? t('Choose another file') : t('Choose a file'),
      disabled: v.running,
      onclick: async () => {
        const r = await api.fileChoose().catch((e) => ({ ok: false, error: String(e) }));
        if (r.cancelled) return;
        fileNote = r.ok ? '' : tm(r.error);
        draw();
      },
    });
    const zone = h(
      'div',
      { class: 'card dropzone' },
      ic('file-up', 24),
      h('strong', { text: t('Drop an audio or video file on this window') }),
      h('p', { class: 'hint', text: t('MP3, M4A, WAV, OGG, FLAC, MP4, MOV, WebM and more, up to 2 GB.') }),
      v.file ? null : choose
    );
    fileDragSink = (on) => zone.classList.toggle('over', on);
    parts.push(zone);
    if (v.file) {
      const go_ = h('button', {
        class: 'btn primary',
        type: 'button',
        text: v.result ? t('Transcribe again') : t('Transcribe'),
        disabled: v.running || !S.hasKey,
        onclick: () => {
          fileNote = '';
          const job = api.fileTranscribe(fileSpeakers).catch((e) => ({ ok: false, error: String(e) }));
          setTimeout(draw, 150);
          job.then((r) => {
            fileNote = r.ok ? '' : r.cancelled ? t('Stopped. The file was deleted from Gemini.') : tm(r.error);
            if (r.ok && current !== 'files') note(t('The transcript is ready'));
            if (current === 'files') draw();
          });
        },
      });
      parts.push(
        h(
          'div',
          { class: 'card rows' },
          h(
            'div',
            { class: 'row file-row' },
            ic('file-audio', 20),
            h('div', { class: 'row-body' }, h('div', { class: 'row-title file-name', text: v.file.name }), h('div', { class: 'row-sub mono', text: fmtBytes(v.file.size) + (v.file.video ? ` · ${t('Video')}` : '') })),
            choose
          ),
          setRow(t('Mark who is speaking'), t('Adds Speaker 1, Speaker 2 or a name when someone else talks.'), sw(fileSpeakers, (on) => (fileSpeakers = on), t('Mark who is speaking'))),
          h('div', { class: 'row file-go' }, h('p', { class: 'hint row-body', text: t('The file goes to Gemini with your key and is deleted there when the transcript is done. Long recordings take a few minutes.') }), go_)
        )
      );
    }
    if (v.running) {
      const label = h('span', { text: fileStepText(v.progress) });
      const bar = h('span', { class: 'meter-bar' });
      const setBar = (p) => {
        label.textContent = fileStepText(p);
        bar.style.width = p && p.step === 'upload' && p.total ? `${Math.floor((p.done / p.total) * 100)}%` : '100%';
        bar.parentElement?.classList.toggle('busy', !(p && p.step === 'upload'));
      };
      const meter = h('span', { class: 'meter wide' }, bar);
      const cancel = h('button', {
        class: 'btn',
        type: 'button',
        text: t('Cancel'),
        onclick: () => {
          cancel.disabled = true;
          api.fileCancel();
        },
      });
      parts.push(h('div', { class: 'card file-progress', role: 'status' }, h('div', { class: 'file-step' }, label, meter), cancel));
      setBar(v.progress);
      fileProgressSink = setBar;
    } else fileProgressSink = null;
    if (fileNote) parts.push(h('p', { class: 'file-note', role: 'alert', text: fileNote }));
    if (v.result && !v.running) {
      const r = v.result;
      if (r.empty) {
        parts.push(h('div', { class: 'card empty' }, h('strong', { text: t('No speech was found in this file.') })));
      } else {
        const textBox = h('div', { class: 'transcript', tabindex: '0', text: fileTimes ? r.timed : r.text });
        const saved = (res) => {
          if (res.ok) note(t('Saved'));
          else if (!res.cancelled) note(t('The file could not be saved.'));
        };
        parts.push(
          h(
            'section',
            { class: 'section' },
            h('div', { class: 'section-head' }, h('h2', { text: r.name }), h('span', { class: 'hint mono', text: t('{n} words', { n: new Intl.NumberFormat(dateLocale()).format(r.words) }) })),
            h(
              'div',
              { class: 'card' },
              h(
                'div',
                { class: 'transcript-bar' },
                seg(
                  [
                    ['text', t('Text')],
                    ['timed', t('With times')],
                  ],
                  fileTimes ? 'timed' : 'text',
                  (v2) => {
                    fileTimes = v2 === 'timed';
                    textBox.textContent = fileTimes ? r.timed : r.text;
                  }
                ),
                h(
                  'div',
                  { class: 'head-actions' },
                  h('button', { class: 'btn', type: 'button', text: t('Copy'), onclick: () => api.copy(fileTimes ? r.timed : r.text).then(() => note(t('Copied'))) }),
                  h('button', { class: 'btn', type: 'button', text: t('Save as text'), onclick: () => api.fileSave('txt', fileTimes).then(saved, () => saved({ ok: false })) }),
                  h('button', { class: 'btn', type: 'button', text: t('Save as subtitles'), title: t('An SRT file for video players and editors'), onclick: () => api.fileSave('srt', false).then(saved, () => saved({ ok: false })) })
                )
              ),
              textBox
            ),
            h('div', { class: 'field-row end gap-top' }, h('button', { class: 'btn ghost', type: 'button', text: t('Clear'), onclick: () => api.fileClear().then(() => ((fileNote = ''), draw())) }))
          )
        );
      }
    }
    body.replaceChildren(...parts);
  };
  fileReload = draw;
  draw();
  return [pageHead(t('Transcribe a file'), t('Turn a recording into text: an interview, a lecture, a voice note or a video. It uses your languages and dictionary words.')), body];
}

// ---------- Dictionary ----------
// A note for the Dictionary page that outlives its redraw.
let dictNote = '';
function dictionary() {
  const words = S.settings.dictionary;
  const input = h('input', { class: 'input', placeholder: t('A name, brand or term'), maxlength: '80' });
  const add = async () => {
    const vals = input.value
      .split(',')
      .map((v) => v.trim())
      .filter(Boolean);
    if (!vals.length) return;
    const have = new Set(words.map((w) => w.toLowerCase()));
    const fresh = vals.filter((v) => !have.has(v.toLowerCase()) && have.add(v.toLowerCase()));
    if (!fresh.length) {
      note(vals.length === 1 ? t('“{word}” is already in your dictionary', { word: vals[0] }) : t('These words are already in your dictionary'));
      input.select();
      return;
    }
    await save({ dictionary: [...words, ...fresh] });
    render(true);
    document.querySelector('.add-form .input')?.focus();
  };
  input.addEventListener('keydown', (e) => e.key === 'Enter' && add());
  const list = words.length
    ? h(
        'div',
        { class: 'words' },
        words.map((w) =>
          h(
            'span',
            { class: 'word' },
            h('span', { text: w }),
            h('button', {
              type: 'button',
              'aria-label': t('Remove {word}', { word: w }),
              html: window.icon('x', 14),
              onclick: async () => {
                await save({ dictionary: words.filter((x) => x !== w) });
                render(true);
              },
            })
          )
        )
      )
    : h('div', { class: 'empty' }, h('strong', { text: t('No words yet') }), t('Add the names of people you write to, your company, products and technical terms.'));
  // Words you corrected dictations to twice (memory::SUGGEST_AFTER), newest
  // first. Nothing is added without your OK.
  const fixes = S.settings.wordFixes || [];
  const offered = fixes.filter((f) => f.seen >= 2).slice(0, 8);
  const answer = async (f, add) => {
    const rest = fixes.filter((x) => x.word !== f.word);
    await save(add ? { dictionary: [...words, f.word], wordFixes: rest } : { dismissedWords: [...(S.settings.dismissedWords || []), f.word], wordFixes: rest });
    render(true);
  };
  const inbox = offered.length
    ? h(
        'section',
        { class: 'section' },
        h('div', { class: 'section-head' }, h('h2', { text: t('Suggested from your corrections') })),
        h(
          'div',
          { class: 'card suggest' },
          offered.map((f) =>
            h(
              'div',
              { class: 'suggest-row' },
              h('div', { class: 'suggest-text' }, h('strong', { text: f.word }), h('span', { class: 'hint', text: f.from ? t('You changed “{from}” to it, {n} times', { from: f.from, n: f.seen }) : t('You corrected to it {n} times', { n: f.seen }) })),
              h('button', { class: 'btn', type: 'button', text: t('No thanks'), 'aria-label': t('Don’t add {word}', { word: f.word }), onclick: () => answer(f, false) }),
              h('button', { class: 'btn primary', type: 'button', text: t('Add'), 'aria-label': t('Add {word}', { word: f.word }), onclick: () => answer(f, true) })
            )
          )
        )
      )
    : null;
  const fileNote = h('p', { class: 'hint', role: 'status', text: dictNote });
  dictNote = '';
  // One file dialog at a time.
  const fileButtons = [];
  const oneDialog = (fn) => async () => {
    if (fileButtons.some((b) => b.disabled)) return;
    for (const b of fileButtons) b.disabled = true;
    try {
      await fn();
    } finally {
      for (const b of fileButtons) b.disabled = false;
    }
  };
  const importWords = async () => {
    const r = await api.dictionaryImport().catch((e) => ({ ok: false, error: String(e) }));
    if (!r.ok) {
      fileNote.textContent = r.cancelled ? '' : r.error ? t(r.error) : t('The file could not be read.');
      return;
    }
    const have = new Set(words.map((w) => w.toLowerCase()));
    const fresh = r.words.filter((w) => !have.has(w.toLowerCase()));
    if (fresh.length) await save({ dictionary: [...fresh, ...words] });
    dictNote = t('Added {n} words', { n: Math.max(0, S.settings.dictionary.length - words.length) });
    render(true);
  };
  const exportWords = async () => {
    const r = await api.dictionaryExport().catch((e) => ({ ok: false, error: String(e) }));
    fileNote.textContent = r.ok ? t('Saved {n} words', { n: r.count }) : r.cancelled ? '' : r.error ? t(r.error) : t('The file could not be saved.');
  };
  const packBox = h('div', { class: 'card rows' });
  api.termPacks().then((packs) => {
    const on = new Set(S.settings.termPacks || []);
    packBox.replaceChildren(
      ...packs.map((p) =>
        setRow(`${p.name} (${p.count})`, p.description, sw(on.has(p.id), (v) => {
          if (v) on.add(p.id);
          else on.delete(p.id);
          save({ termPacks: [...on] });
        }, p.name))
      )
    );
  });
  return [
    pageHead(t('Dictionary'), t('Words Vocalis should always spell your way. They are sent to the recognizer as hints and enforced during cleanup.')),
    h(
      'div',
      { class: 'card' },
      h(
        'div',
        { class: 'add-form' },
        h('div', { class: 'field-row' }, input, h('button', { class: 'btn primary', type: 'button', onclick: add }, ic('plus', 16), h('span', { text: t('Add') }))),
        h('p', { class: 'hint', text: t('Separate several words with commas.') }),
        h('div', { class: 'field-row' }, ...['Import words', 'Save words'].map((label, i) => {
          const b = h('button', { class: 'btn', type: 'button', text: t(label), onclick: oneDialog(i ? exportWords : importWords) });
          fileButtons.push(b);
          return b;
        })),
        h('p', { class: 'hint', text: t('A text file with one word per line, or words separated by commas. Saving writes your words to a plain text file.') }),
        fileNote
      )
    ),
    inbox,
    h('section', { class: 'section' }, h('div', { class: 'section-head' }, h('h2', { text: t('Term packs') })), h('p', { class: 'hint', text: t('Ready-made word lists. The words of the packs that are on go to Gemini with your own words.') }), packBox),
    h('section', { class: 'section' }, h('div', { class: 'section-head' }, h('h2', { text: `${words.length} ${words.length === 1 ? 'word' : 'words'}` })), h('div', { class: 'card' }, list)),
  ];
}

// ---------- Memory ----------
function memory() {
  const items = S.settings.corrections;
  const from = h('input', { class: 'input', placeholder: 'Maria Lopez', maxlength: '80', 'aria-label': t('Vocalis writes') });
  const to = h('input', { class: 'input', placeholder: 'Mariana Lopez', maxlength: '200', 'aria-label': t('Write instead') });
  const add = async () => {
    const f = from.value.trim();
    const w = to.value.trim();
    if (!f || !w || f === w) return;
    await save({ corrections: [{ from: f, to: w }, ...items.filter((c) => c.from.toLowerCase() !== f.toLowerCase())] });
    render(true);
  };
  for (const el of [from, to]) el.addEventListener('keydown', (ev) => ev.key === 'Enter' && add());
  return [
    pageHead(t('Memory'), t('Mistakes you have fixed once are fixed for good. Vocalis passes these to the recognizer and the cleanup step, then checks the final text against them.')),
    h(
      'div',
      { class: 'card rows' },
      setRow(t('Learn from my fixes'), t('When you fix a dictation in History, remember the words you changed.'), sw(S.settings.learnFromEdits, (v) => save({ learnFromEdits: v }), t('Learn from my fixes')))
    ),
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Add a correction') })),
      h(
        'div',
        { class: 'card' },
        h(
          'div',
          { class: 'add-form' },
          h('div', { class: 'pair' }, h('label', {}, t('Vocalis writes'), from), h('span', { class: 'pair-arrow' }, ic('arrow-right', 16)), h('label', {}, t('Write instead'), to)),
          h('div', {}, h('button', { class: 'btn primary', type: 'button', onclick: add }, ic('plus', 16), h('span', { text: t('Remember') })))
        )
      )
    ),
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: `${items.length} ${items.length === 1 ? 'correction' : 'corrections'}` })),
      h(
        'div',
        { class: 'card rows' },
        items.length
          ? items.map((c) =>
              h(
                'div',
                { class: 'row' },
                h('div', { class: 'row-body mapping' }, h('span', { class: 'from', text: c.from }), ic('arrow-right', 14), h('span', { class: 'to', text: c.to })),
                h('button', {
                  class: 'ghost icon-btn',
                  type: 'button',
                  'aria-label': t('Forget {word}', { word: c.from }),
                  title: t('Forget'),
                  html: window.icon('trash-2', 16),
                  onclick: (ev) => removeRow(ev.currentTarget, () => save({ corrections: items.filter((x) => x !== c) })),
                })
              )
            )
          : h('div', { class: 'empty' }, h('strong', { text: t('Nothing learned yet') }), t('Open History, press the pencil on a dictation and fix the words that came out wrong.'))
      )
    ),
  ];
}

// ---------- Snippets ----------
const VARIABLES = [
  ['{date}', tl('today’s date')],
  ['{time}', tl('the time now')],
  ['{clipboard}', tl('what you last copied')],
  ['{cursor}', tl('where the cursor stops')],
];
function snippets() {
  const items = S.settings.snippets;
  const trig = h('input', { class: 'input', placeholder: t('my address'), maxlength: '80' });
  const text = h('textarea', { class: 'textarea', placeholder: '221B Baker Street, London NW1 6XE', maxlength: '5000' });
  const add = async () => {
    if (!trig.value.trim() || !text.value.trim()) {
      note(t('Fill in both the phrase and the text to insert'));
      (trig.value.trim() ? text : trig).focus();
      return;
    }
    await save({ snippets: [...items.filter((s) => s.trigger.toLowerCase() !== trig.value.trim().toLowerCase()), { trigger: trig.value.trim(), text: text.value }] });
    render(true);
  };
  return [
    pageHead(t('Snippets'), t('Say a short phrase, get the full text. Useful for addresses, links, sign-offs and boilerplate replies.')),
    h(
      'div',
      { class: 'card' },
      h(
        'div',
        { class: 'add-form' },
        h('label', {}, t('When I say'), trig),
        h('label', {}, t('Insert'), text),
        h('p', { class: 'hint' }, t('You can use:'), ' ', ...VARIABLES.flatMap(([name, what], i) => [i ? ', ' : '', h('span', { class: 'mono', text: name }), ` (${t(what)})`]), '. ', t('They are filled in on this PC when the text is typed. To get the word itself, type:'), ' ', h('span', { class: 'mono', text: '{{date}}' }), '.'),
        h('div', {}, h('button', { class: 'btn primary', type: 'button', onclick: add }, ic('plus', 16), h('span', { text: t('Save snippet') })))
      )
    ),
    h(
      'div',
      { class: 'card rows' },
      setRow(t('Write date and time in Bangla'), t('For example ৫ ডিসেম্বর ২০২৬ and বিকাল ৩:০৭.'), sw(S.settings.banglaDates, (v) => save({ banglaDates: v }), t('Write date and time in Bangla')))
    ),
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: `${items.length} ${items.length === 1 ? 'snippet' : 'snippets'}` })),
      h(
        'div',
        { class: 'card rows' },
        items.length
          ? items.map((s) =>
              h(
                'div',
                { class: 'row' },
                h('div', { class: 'row-body' }, h('div', { class: 'row-title' }, '“', s.trigger, '”'), h('div', { class: 'snippet-text', text: s.text })),
                h('button', {
                  class: 'ghost icon-btn',
                  type: 'button',
                  'aria-label': t('Delete snippet'),
                  html: window.icon('trash-2', 16),
                  onclick: (ev) => removeRow(ev.currentTarget, () => save({ snippets: items.filter((x) => x !== s) })),
                })
              )
            )
          : h('div', { class: 'empty' }, h('strong', { text: t('No snippets yet') }), t('Save one above, then say its phrase while dictating.'))
      )
    ),
    macroSection(),
  ];
}

// ---------- voice macros ----------
// The steps are built here only: keys from the recorder below, text typed in
// the editor, waits. What is said only picks a macro by its whole name.
const MACRO_KEYS = { Enter: 'Enter', Tab: 'Tab', Escape: 'Esc', Backspace: 'Backspace', Delete: 'Delete', Insert: 'Insert', ArrowUp: 'Up', ArrowDown: 'Down', ArrowLeft: 'Left', ArrowRight: 'Right', Home: 'Home', End: 'End', PageUp: 'PageUp', PageDown: 'PageDown' };
function macroKeyName(e) {
  if (e.code === 'Space') return 'Space';
  if (MACRO_KEYS[e.key]) return MACRO_KEYS[e.key];
  if (/^Key[A-Z]$/.test(e.code)) return e.code.slice(3);
  if (/^Digit[0-9]$/.test(e.code)) return e.code.slice(5);
  if (/^F([1-9]|1[0-2])$/.test(e.key)) return e.key;
  // Punctuation by its place on the keyboard, whatever the layout prints on it.
  return MACRO_PUNCT[e.code] || null;
}
const MACRO_PUNCT = { Minus: 'Minus', Equal: 'Equals', Comma: 'Comma', Period: 'Period', Slash: 'Slash', Semicolon: 'Semicolon', Quote: 'Quote', BracketLeft: 'LeftBracket', BracketRight: 'RightBracket', Backslash: 'Backslash', Backquote: 'Backtick' };
const stepCombo = (k) => [k.ctrl && 'Ctrl', k.alt && 'Alt', k.shift && 'Shift', k.key].filter(Boolean).join(' + ');
let macroDraft = null;

function macroSection() {
  const list = h('div', { class: 'card rows' });
  const msg = h('p', { class: 'hint', role: 'status' });
  const draw = () => {
    if (!macroDraft) return;
    list.replaceChildren(
      ...(macroDraft.length
        ? macroDraft.map((m, mi) => {
            const name = h('input', { class: 'input', value: m.name, placeholder: t('send it'), maxlength: '40', 'aria-label': t('Name to say') });
            name.oninput = () => (m.name = name.value);
            const steps = m.steps.map((st, si) => {
              let ctl;
              if (st.kind === 'keys') {
                ctl = h('input', { class: 'input mono', readonly: true, value: st.key ? stepCombo(st) : '', placeholder: t('Click, then press the keys'), 'aria-label': t('Keys') });
                ctl.onkeydown = (e) => {
                  const key = macroKeyName(e);
                  if (!key) return; // a modifier alone: wait for the key
                  e.preventDefault();
                  Object.assign(st, { key, ctrl: e.ctrlKey, alt: e.altKey, shift: e.shiftKey });
                  ctl.value = stepCombo(st);
                };
              } else if (st.kind === 'text') {
                ctl = h('textarea', { class: 'textarea', maxlength: '500', 'aria-label': t('Text') });
                ctl.value = st.text || '';
                ctl.oninput = () => (st.text = ctl.value);
              } else {
                ctl = h('input', { class: 'input', type: 'number', min: '0.05', max: '5', step: '0.05', value: String((st.ms || 500) / 1000), 'aria-label': t('Wait (seconds)') });
                ctl.oninput = () => (st.ms = Math.round(Number(ctl.value) * 1000));
              }
              const label = { keys: t('Keys'), text: t('Text'), wait: t('Wait (seconds)') }[st.kind];
              const del = h('button', { class: 'ghost icon-btn', type: 'button', 'aria-label': t('Delete step'), html: window.icon('x', 16) });
              del.onclick = () => {
                m.steps.splice(si, 1);
                draw();
              };
              return h('div', { class: 'macro-step' }, h('span', { class: 'macro-kind', text: `${si + 1}. ${label}` }), ctl, del);
            });
            const add = (kind, extra) => () => {
              m.steps.push({ kind, ...extra });
              draw();
            };
            const remove = h('button', { class: 'btn', type: 'button', text: t('Delete macro') });
            remove.onclick = () => {
              macroDraft.splice(mi, 1);
              draw();
            };
            return h(
              'div',
              { class: 'macro' },
              h('label', { class: 'macro-name' }, t('Name to say'), name),
              ...steps,
              h(
                'div',
                { class: 'btn-line' },
                h('button', { class: 'btn', type: 'button', onclick: add('keys', { key: '', ctrl: false, alt: false, shift: false }) }, ic('plus', 16), h('span', { text: t('Keys') })),
                h('button', { class: 'btn', type: 'button', onclick: add('text', { text: '' }) }, ic('plus', 16), h('span', { text: t('Text') })),
                h('button', { class: 'btn', type: 'button', onclick: add('wait', { ms: 500 }) }, ic('plus', 16), h('span', { text: t('Wait (seconds)') })),
                remove
              )
            );
          })
        : [h('div', { class: 'empty' }, h('strong', { text: t('No macros yet') }), t('Add one, give it a name, then say the name alone while dictating.'))])
    );
  };
  const addMacro = () => {
    macroDraft = macroDraft || [];
    macroDraft.push({ name: '', steps: [{ kind: 'keys', key: 'Enter', ctrl: false, alt: false, shift: false }] });
    draw();
    list.querySelectorAll('.macro-name input').item(macroDraft.length - 1)?.focus();
  };
  const saveBtn = h('button', { class: 'btn primary', type: 'button' }, ic('check', 16), h('span', { text: t('Save macros') }));
  saveBtn.onclick = async () => {
    saveBtn.disabled = true;
    const r = await api.macrosSave(macroDraft || []);
    saveBtn.disabled = false;
    if (!r.ok) return void (msg.textContent = tm(r.error));
    macroDraft = r.macros;
    msg.textContent = '';
    draw();
    note(t('Macros saved'));
  };
  api
    .macrosGet()
    .then((m) => {
      macroDraft = m;
      draw();
    })
    .catch(() => {});
  return h(
    'section',
    { class: 'section' },
    h('div', { class: 'section-head' }, h('h2', { text: t('Voice macros') }), h('button', { class: 'btn', type: 'button', onclick: addMacro }, ic('plus', 16), h('span', { text: t('Add macro') }))),
    h('p', { class: 'hint', text: t('Say a macro name alone and Vocalis presses the keys and types the text you set here, in the app in front. A sentence that contains the name is typed as usual. Only you make the steps: nothing you say is turned into keys.') }),
    list,
    h('div', { class: 'btn-line gap-top' }, saveBtn),
    msg
  );
}

// ---------- Modes ----------
const STYLE_NAMES = { auto: tl('Neutral'), formal: tl('Formal'), casual: tl('Casual'), code: tl('Code'), brief: tl('Agent brief'), verbatim: tl('Verbatim') };
const STYLE_DESC = {
  auto: tl('Matches how formally you speak. Complete sentences.'),
  formal: tl('Polished grammar for email and documents. Greetings and sign-offs on their own lines.'),
  casual: tl('Chat tone. Keeps contractions, no full stop after a one-liner.'),
  code: tl('Keeps identifiers, file names and commands exact. "camel case user id" becomes userId.'),
  brief: tl('For AI assistants: thinking out loud becomes a clear prompt, goal first, then details and requirements. Keeps every fact and file name, adds nothing. Not typed while you talk.'),
  verbatim: tl('Only punctuation and capitals. Every word stays.'),
};
function styleSelect(value, onchange) {
  const sel = h('select', { class: 'select' }, Object.entries(STYLE_NAMES).map(([v, l]) => h('option', { value: v, text: t(l) })));
  sel.value = value;
  sel.onchange = () => onchange(sel.value);
  return sel;
}

// A Mode's choice that keeps the main setting.
const SAME = tl('Same as main settings');
function modeSelect(options, value, onchange, label) {
  const sel = h('select', { class: 'select', 'aria-label': label }, h('option', { value: '', text: t(SAME) }), options.map(([v, l]) => h('option', { value: v, text: l })));
  sel.value = value || '';
  sel.onchange = () => onchange(sel.value);
  return sel;
}
function modeModelSelect(value, onchange) {
  const sel = h('select', { class: 'select', 'aria-label': t('Writing model') });
  const fill = () => {
    const list = (modelLists && modelLists.text) || [];
    const vals = [...new Set([value, ...list].filter(Boolean))];
    sel.replaceChildren(h('option', { value: '', text: t(SAME) }), ...vals.map((v) => h('option', { value: v, text: v })));
    sel.value = value || '';
  };
  fill();
  sel.onchange = () => {
    value = sel.value;
    onchange(sel.value);
  };
  if (!modelLists && S.hasKey) {
    api.models().then((r) => {
      if (r.ok) {
        modelLists = r;
        fill();
      }
    });
  }
  return sel;
}

// A Mode's own shortcut: hold it to dictate in that Mode, in any app.
function modeShortcut(m, modes, saveNow) {
  const box = h('div', { class: 'btn-line' });
  const same = (a, b) => a.length === b.length && a.every((k) => b.includes(k));
  const show = () => {
    const set = h('button', { class: 'hk-btn', type: 'button', title: t('Click, then press the new keys') }, m.shortcut.length ? keycaps(m.shortcut) : h('span', { text: t('Set a shortcut') }));
    set.onclick = async () => {
      set.dataset.rec = 'true';
      set.replaceChildren(h('span', { text: t('Press the keys, then release') }));
      const combo = await api.recordHotkey();
      set.dataset.rec = 'false';
      if (combo && combo.length) {
        const hasMod = combo.some((k) => ['Ctrl', 'Alt', 'Meta'].includes(k)) || combo.some((k) => /^F\d+$/.test(k));
        const hk = S.settings.hotkeys;
        const main = [hk.dictate, hk.handsFree, hk.command].some((c) => same(c, combo));
        const other = modes.find((o) => o !== m && same(o.shortcut || [], combo));
        if (!hasMod) note(t('Use Ctrl, Alt or Win in a shortcut so it does not block typing'));
        else if (main) note(t('That shortcut is already used for dictating'));
        else if (other) note(t('That shortcut is already used by {mode}', { mode: other.name }));
        else {
          m.shortcut = combo;
          await saveNow();
          note(t('Shortcut saved'));
          return;
        }
      }
      show();
    };
    const clear = m.shortcut.length
      ? h('button', {
          class: 'ghost icon-btn',
          type: 'button',
          'aria-label': t('Remove shortcut'),
          html: window.icon('x', 16),
          onclick: () => {
            m.shortcut = [];
            saveNow();
          },
        })
      : null;
    box.replaceChildren(set, ...(clear ? [clear] : []));
  };
  show();
  return box;
}

// What a recipe sets, shown before it is added.
function recipeSummary(r) {
  const m = r.mode;
  const lines = [];
  if (r.description) lines.push(r.description, '');
  const style = STYLE_NAMES[m.style];
  if (style) lines.push(`${t('Writing style')}: ${t(style)}`);
  const out = OUTPUTS.find(([v]) => v === m.outputLanguage);
  if (out && m.outputLanguage) lines.push(`${t('Write in')}: ${t(out[1])}`);
  if (m.apps.length) lines.push(`${t('Apps and websites')}: ${m.apps.map((a) => a.match).join(', ')}`);
  if (m.words.length) lines.push(`${t('Words to spell right')}: ${m.words.join(', ')}`);
  if (m.pressEnter) lines.push(t('Press Enter after'));
  if (m.askFirst) lines.push(t('Ask first'));
  if (m.instructions) lines.push('', `${t('Extra instructions')}:`, m.instructions);
  return lines.join('\n');
}

// Lets the person pick a recipe, shows what it sets, and resolves to the
// new Mode, or null.
function pickRecipe() {
  return new Promise(async (resolve) => {
    const id = 'm' + Date.now().toString(36);
    const list = (await api.recipes().catch(() => [])) || [];
    let chosen = null;
    const d = h('dialog', { class: 'ask recipes', 'aria-labelledby': 'recipes-title' });
    const pick = async (get) => {
      const r = await get().catch((e) => ({ ok: false, error: String(e) }));
      if (!r || r.cancelled) return;
      if (!r.ok) {
        note.textContent = t(r.error || 'This is not a Vocalis recipe file');
        return;
      }
      chosen = r.recipe;
      d.close();
    };
    const rows = list.map((p) =>
      h(
        'button',
        { class: 'recipe', type: 'button', onclick: () => pick(() => api.recipeCheck(p.file, id)) },
        h('span', { class: 'recipe-name', text: p.name }),
        h('span', { class: 'recipe-sub', text: p.description })
      )
    );
    const fileBtn = h('button', { class: 'btn', type: 'button', onclick: () => pick(() => api.recipeImport(id)) }, ic('file-up', 16), h('span', { text: t('From a file…') }));
    const cancelBtn = h('button', { class: 'btn', type: 'button', text: t('Cancel'), onclick: () => d.close() });
    const note = h('p', { class: 'ask-text recipe-note', role: 'alert' });
    d.append(
      h(
        'div',
        { class: 'ask-body' },
        h('h2', { class: 'ask-title', id: 'recipes-title', text: t('Recipes') }),
        h('p', { class: 'ask-text', text: t('A recipe is a ready-made Mode. Nothing in it runs: you see everything it sets before it is added.') }),
        h('div', { class: 'recipe-list' }, rows),
        note,
        h('div', { class: 'ask-actions' }, fileBtn, h('span', { class: 'grow' }), cancelBtn)
      )
    );
    d.addEventListener('click', (e) => e.target === d && d.close());
    d.addEventListener('close', async () => {
      d.remove();
      if (!chosen) return resolve(null);
      const yes = await ask({ title: t('Add “{name}”?', { name: chosen.name }), text: recipeSummary(chosen), ok: t('Add Mode') });
      resolve(yes ? chosen.mode : null);
    });
    document.body.append(d);
    d.showModal();
    (rows[0] || fileBtn).focus();
  });
}

function styles() {
  const modes = S.settings.modes.map((m) => ({ ...m, apps: m.apps.map((a) => ({ ...a })), shortcut: [...(m.shortcut || [])] }));
  const clean = () => modes.map((m) => ({ ...m, apps: m.apps.filter((a) => a.match.trim()) }));
  const persist = debounce(() => save({ modes: clean() }), 400);
  const saveNow = async () => {
    await save({ modes: clean() });
    render(true);
  };
  const cards = modes.map((m, idx) => {
    const name = h('input', { class: 'input mode-name', value: m.name, maxlength: '60', 'aria-label': t('Mode name') });
    name.oninput = () => {
      m.name = name.value;
      persist();
    };
    const apps = m.apps.map((a, ai) => {
      const inp = h('input', { class: 'input', value: a.match, placeholder: 'slack.exe', maxlength: '120', 'aria-label': t('App or website') });
      inp.oninput = () => {
        a.match = inp.value;
        persist();
      };
      const field = h('select', { class: 'select', 'aria-label': t('Match on') }, h('option', { value: 'process', text: t('App file') }), h('option', { value: 'title', text: t('Window title') }));
      field.value = a.field;
      field.onchange = () => {
        a.field = field.value;
        persist();
      };
      return h(
        'div',
        { class: 'rule mode-app' },
        inp,
        field,
        h('button', {
          class: 'ghost icon-btn',
          type: 'button',
          'aria-label': t('Remove app'),
          html: window.icon('x', 16),
          onclick: () => {
            m.apps.splice(ai, 1);
            saveNow();
          },
        })
      );
    });
    const instructions = h('textarea', { class: 'textarea', maxlength: '1000', placeholder: t('For example: sign every email as Sam.'), 'aria-label': t('Extra instructions') });
    instructions.value = m.instructions;
    instructions.oninput = () => {
      m.instructions = instructions.value;
      persist();
    };
    const words = h('textarea', { class: 'textarea', rows: '3', placeholder: t('One word or name per line'), 'aria-label': t('Words to spell right') });
    words.value = (m.words || []).join('\n');
    words.oninput = () => {
      m.words = words.value.split('\n').map((w) => w.trim()).filter(Boolean).slice(0, 100);
      persist();
    };
    return h(
      'div',
      { class: 'card rows mode' },
      h(
        'div',
        { class: 'mode-head' },
        name,
        sw(m.on, (v) => {
          m.on = v;
          persist();
        }, t('Mode on')),
        idx > 0
          ? h('button', {
              class: 'ghost icon-btn flip',
              type: 'button',
              'aria-label': t('Move up'),
              title: t('Move up: the first matching Mode wins'),
              html: window.icon('chevron-down', 16),
              onclick: () => {
                modes.splice(idx - 1, 0, modes.splice(idx, 1)[0]);
                saveNow();
              },
            })
          : h('span'),
        h('button', {
          class: 'ghost icon-btn',
          type: 'button',
          'aria-label': t('Save as recipe'),
          title: t('Save as recipe: a file to share this Mode. Its shortcut and model stay here.'),
          html: window.icon('file-up', 16),
          onclick: async () => {
            await save({ modes: clean() });
            const r = await api.recipeExport(m.id).catch((e) => ({ ok: false, error: String(e) }));
            if (!r.ok && !r.cancelled) await ask({ title: t('The recipe was not saved'), text: t(r.error || 'The file could not be saved.'), cancel: null });
          },
        }),
        h('button', {
          class: 'ghost icon-btn',
          type: 'button',
          'aria-label': t('Remove Mode'),
          html: window.icon('trash-2', 16),
          onclick: () => {
            modes.splice(idx, 1);
            saveNow();
          },
        })
      ),
      h(
        'div',
        { class: 'set stack' },
        h('div', {}, h('div', { class: 'row-title', text: t('Apps and websites') }), h('div', { class: 'row-sub', text: t('Part of the app file name, or of the window title (a website shows its name there).') })),
        h(
          'div',
          { class: 'ctl left mode-apps' },
          apps,
          h(
            'button',
            {
              class: 'btn',
              type: 'button',
              onclick: async () => {
                m.apps.push({ match: '', field: 'process' });
                await save({ modes: clean() });
                // Keep the empty row on screen, ready to type in.
                S.settings.modes = modes;
                render(true);
                const rows = document.querySelectorAll('#view .mode')[idx]?.querySelectorAll('.mode-app .input');
                rows?.[rows.length - 1]?.focus();
              },
            },
            ic('plus', 16),
            h('span', { text: t('Add app or website') })
          )
        )
      ),
      setRow(t('Shortcut'), t('Hold it to dictate in this Mode, in any app. A shortcut that starts with your Dictate keys works too: press its last key right after them.'), modeShortcut(m, modes, saveNow)),
      setRow(t('Writing style'), null, modeSelect(Object.entries(STYLE_NAMES).map(([v, l]) => [v, t(l)]), m.style, (v) => {
        m.style = v;
        persist();
      }, t('Writing style'))),
      setRow(t('Extra instructions'), t('Your own words to the writing model, used only here.'), instructions, true),
      setRow(t('Words to spell right'), t('Added to your Dictionary while this Mode is used.'), words, true),
      setRow(t('Write in'), null, modeSelect(OUTPUTS.map(([v, l]) => [v, t(l)]), m.outputLanguage, (v) => {
        m.outputLanguage = v;
        persist();
      }, t('Write in'))),
      setRow(t('Bangla: address people as'), null, modeSelect(BN_ADDRESS, m.bnAddress, (v) => {
        m.bnAddress = v;
        persist();
      }, t('Bangla: address people as'))),
      setRow(t('Bangla: চলিত or সাধু'), null, modeSelect(BN_FORMS, m.bnForm, (v) => {
        m.bnForm = v;
        persist();
      }, t('Bangla: চলিত or সাধু'))),
      setRow(t('English words inside Bangla or Hindi'), null, modeSelect(ENGLISH_WORDS.map(([v, l]) => [v, t(l)]), m.englishWords, (v) => {
        m.englishWords = v;
        persist();
      }, t('English words inside Bangla or Hindi'))),
      setRow(t('Writing model'), t('Gemini model for this Mode.'), modeModelSelect(m.textModel, (v) => {
        m.textModel = v;
        persist();
      })),
      setRow(t('How text goes in'), m.insertMethod === 'ask' ? t('What you say is a question. Gemini answers it with Google Search in a card near the cursor; nothing is typed unless you choose Type it. Only this Mode’s shortcut starts it: apps and websites above are not used.') : null, modeSelect([['type', t('Type it')], ['paste', t('Paste it')], ['ask', t('Answer it in a card (Ask)')]], m.insertMethod, (v) => {
        const was = m.insertMethod;
        m.insertMethod = v;
        persist();
        if ((was === 'ask') !== (v === 'ask')) setTimeout(() => render(true), 0);
      }, t('How text goes in'))),
      setRow(t('Press Enter after'), t('For chat apps: sends the message. A sent message cannot be taken back with Fix last.'), sw(m.pressEnter, (v) => {
        m.pressEnter = v;
        persist();
      }, t('Press Enter after'))),
      m.insertMethod === 'ask'
        ? null
        : setRow(t('Ask first'), t('Shows the text in a small window before it goes in, to change, copy or drop it. Text is then not typed while you talk.'), sw(!!m.askFirst, (v) => {
            m.askFirst = v;
            persist();
          }, t('Ask first')))
    );
  });
  return [
    pageHead(t('Modes'), t('A Mode is how Vocalis writes in certain apps and websites, or anywhere with its own shortcut. The first Mode that is on and matches the window in front is used. Anything a Mode leaves on “{same}” follows your settings.', { same: t(SAME) })),
    h(
      'div',
      { class: 'card rows' },
      h(
        'div',
        { class: 'set' },
        h('div', {}, h('div', { class: 'row-title', text: t('Everywhere else') }), h('div', { class: 'row-sub', text: t('Writing style when no Mode matches.') })),
        h(
          'div',
          { class: 'ctl' },
          styleSelect(S.settings.defaultStyle, (v) => save({ defaultStyle: v }))
        )
      )
    ),
    h(
      'section',
      { class: 'section' },
      h(
        'div',
        { class: 'section-head' },
        h('h2', { text: t('Modes') }),
        h(
          'button',
          {
            class: 'btn',
            type: 'button',
            disabled: modes.length >= 30,
            onclick: async () => {
              modes.unshift({ id: 'm' + Date.now().toString(36), name: t('New Mode'), on: true, apps: [], style: '', instructions: '', outputLanguage: '', textModel: '', insertMethod: '', pressEnter: false, askFirst: false, shortcut: [] });
              await save({ modes: clean() });
              render(true);
              const first = document.querySelector('#view .mode-name');
              first?.focus();
              first?.select();
            },
          },
          ic('plus', 16),
          h('span', { text: t('Add Mode') })
        ),
        h(
          'button',
          {
            class: 'btn',
            type: 'button',
            disabled: modes.length >= 30,
            title: t('Ready-made Modes, and Modes others shared as a file.'),
            onclick: async () => {
              const mode = await pickRecipe();
              if (!mode) return;
              modes.unshift(mode);
              await save({ modes: clean() });
              render(true);
              document.querySelector('#view .mode-name')?.focus();
            },
          },
          ic('book-open', 16),
          h('span', { text: t('Recipes') })
        ),
        h(
          'button',
          {
            class: 'btn',
            type: 'button',
            title: t('A Mode that answers a spoken question with Google Search, in a card. Give it a shortcut.'),
            disabled: modes.length >= 30,
            onclick: async () => {
              modes.unshift({ id: 'm' + Date.now().toString(36), name: t('Ask'), on: true, apps: [], style: '', instructions: '', outputLanguage: '', textModel: '', insertMethod: 'ask', pressEnter: false, askFirst: false, shortcut: [] });
              await save({ modes: clean() });
              render(true);
            },
          },
          ic('plus', 16),
          h('span', { text: t('Add Ask Mode') })
        )
      ),
      modes.length ? h('div', { class: 'modes' }, cards) : h('p', { class: 'lede', text: t('No Modes yet. Vocalis writes the same way everywhere.') })
    ),
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('What each style does') })),
      h('dl', { class: 'card style-guide' }, Object.entries(STYLE_NAMES).map(([k, l]) => [h('dt', { text: t(l) }), h('dd', { text: t(STYLE_DESC[k]) })]))
    ),
  ];
}

// ---------- Settings ----------
const ENGINES = [
  ['hybrid', tl('Real-time + cleanup'), tl('Words appear while you speak, then Gemini tidies them. Fastest with full cleanup. Recommended.')],
  ['audio', tl('Audio to Gemini'), tl('Sends the whole recording to Gemini after you stop. Slower, sometimes better with heavy accents or mixed languages.')],
  ['live-raw', tl('Real-time only'), tl('Inserts the live transcript as is. Lowest delay, no cleanup or translation.')],
];
const SPEECH_ENGINES = [
  ['gemini', tl('Gemini'), tl('Your voice goes to Gemini, which writes it as you speak. Needs an API key and the internet. Recommended.')],
  ['local', tl('On this PC'), tl('A model on this computer writes your voice after you stop: the recording never leaves it, and it works without the internet or a key. With a key, only the text goes to the writing model for clean-up and translation.')],
  ['auto', tl('Automatic'), tl('Gemini first. When Gemini is offline, out of quota, refuses the key or takes over 10 seconds, the same recording is written on this PC instead, and History marks it. Without a key, everything is written on this PC. Needs a downloaded model.')],
];
const LOCAL_MODELS = {
  'whisper-tiny': [tl('Whisper tiny'), tl('The fastest, for very old PCs. Makes more mistakes.')],
  'whisper-base': [tl('Whisper base'), tl('Fast on most PCs, good with clear speech.')],
  'whisper-small': [tl('Whisper small'), tl('The most accurate. Needs a recent PC.')],
  'moonshine-tiny-en': [tl('Moonshine tiny (English)'), tl('English only. As accurate as Whisper base and several times faster, on any PC.')],
  'vosk-bn': [tl('Vosk small (Bangla)'), tl('Bangla only, in Bangla letters. Whisper cannot write Bangla well.')],
  'whisper-turbo': [tl('Whisper turbo'), tl('Whisper at its most accurate, 99 languages. Needs a strong PC and 1 GB of memory.')],
  'parakeet-v3': [tl('Parakeet v3'), tl('English and 24 European languages. The most accurate for English, and best at question marks.')],
  'omnilingual-300m': [tl('Omnilingual'), tl('1,600 languages, for languages Whisper does not know. Slower, and weak for Bangla.')],
};
const LOCAL_GROUPS = {
  every: tl('Every language'),
  one: tl('One language, faster and more accurate'),
  strong: tl('Most accurate, for strong PCs'),
  more: tl('More languages'),
};
const LOCAL_QUALITY = {
  good: tl('good with {model}, measured'),
  fair: tl('fair with {model}, measured: Gemini or a larger model writes it better'),
  poor: tl('poor with {model}, measured: download the model for it, or use Gemini'),
  other: tl('{model} writes it in its own letters: for mixed speech choose a Whisper model'),
  untested: tl('not measured with {model}: try it with your voice'),
  none: tl('not written on this PC: use Gemini'),
};
const OUTPUTS = [
  ['as-spoken', tl('As spoken')],
  ['en', 'English'],
  ['bn', 'বাংলা'],
  ['banglish', 'Banglish'],
  ['hinglish', 'Hinglish'],
  ['roman-urdu', 'Roman Urdu'],
];
const BN_ADDRESS = [['apni', 'আপনি'], ['tumi', 'তুমি'], ['tui', 'তুই']];
const BN_FORMS = [['cholito', 'চলিত'], ['sadhu', 'সাধু']];
const ENGLISH_WORDS = [['native', tl('In Bangla or Hindi letters')], ['translate', tl('Translated when there is a common word')]];

// How a hands-free pause is heard: loudness, or Silero (downloaded once).
function pauseRow() {
  const desc = h('p', { class: 'engine-desc' });
  const choice = h('div', {});
  const box = h('div', {}, choice, desc);
  const draw = async () => {
    const info = await api.localState().catch(() => null);
    const vad = info && info.supported ? info.vad : null;
    const neural = S.settings.pauseDetection === 'neural' && vad && vad.installed;
    desc.textContent = neural
      ? t('Silero, a small speech detector on this PC, tells your voice from fans, typing and music. Measured with noise: 59% fewer early, missed or misplaced stops.')
      : t('By loudness: works everywhere, but a fan, typing or music can keep a recording going.');
    choice.replaceChildren(
      seg(
        [
          ['level', t('Loudness')],
          ['neural', vad && !vad.installed ? t('Speech detector ({size} MB)', { size: Math.max(1, Math.round(vad.size / 1048576)) }) : t('Speech detector')],
        ],
        neural ? 'neural' : 'level',
        async (v) => {
          if (v === 'level') {
            await save({ pauseDetection: 'level' });
            return draw();
          }
          if (!vad) {
            note(t('This computer\'s processor is too old for the local engine'));
            return draw();
          }
          if (!vad.installed) {
            desc.textContent = t('Downloading…');
            localProgressSink = (p) => {
              if (p && p.model === 'silero-vad') desc.textContent = t('Downloading… {done} of {total} MB', { done: Math.round(p.done / 1048576), total: Math.round(p.total / 1048576) });
            };
            const r = await api.localDownload('silero-vad').catch((e) => ({ ok: false, error: String(e) }));
            localProgressSink = null;
            if (!r.ok) {
              if (!r.cancelled) note(tm(r.error));
              return draw();
            }
          }
          await save({ pauseDetection: 'neural' });
          draw();
        }
      )
    );
  };
  draw();
  return setRow(t('Hear pauses by'), null, box, true);
}

// Where speech becomes text: Gemini, or Whisper on this PC with its files.
function speechSection() {
  const s = S.settings;
  const current = SPEECH_ENGINES.some((e) => e[0] === s.speechEngine) ? s.speechEngine : 'gemini';
  const desc = h('p', { class: 'engine-desc', text: t(SPEECH_ENGINES.find((e) => e[0] === current)[2]) });
  const body = h('div', { class: 'local-body' });
  const section = h(
    'section',
    { class: 'section' },
    h('div', { class: 'section-head' }, h('h2', { text: t('Speech to text') })),
    h(
      'div',
      { class: 'card rows' },
      setRow(
        t('Who writes your voice'),
        null,
        h(
          'div',
          {},
          seg(
            SPEECH_ENGINES.map(([v, l]) => [v, t(l)]),
            current,
            async (v) => {
              await save({ speechEngine: v });
              desc.textContent = t(SPEECH_ENGINES.find((e) => e[0] === v)[2]);
              // Choosing this PC is the go-ahead: the model it needs starts downloading.
              drawLocal(v === 'local' || v === 'auto');
            }
          ),
          desc
        ),
        true
      ),
      body
    )
  );
  let info = null;
  const mb = (n) => `${Math.round(n / 1048576)} MB`;
  const drawLocal = async (autostart = false) => {
    localProgressSink = null;
    const gemini = !['local', 'auto'].includes(S.settings.speechEngine);
    try {
      info = await api.localState();
    } catch (e) {
      body.replaceChildren(gemini ? null : h('p', { class: 'error-text', text: String(e) }));
      return;
    }
    if (gemini) {
      // Back on Gemini: the downloaded files can go.
      const kept = info.models.filter((m) => m.installed);
      const size = kept.reduce((n, m) => n + m.size, 0);
      body.replaceChildren(
        ...(kept.length
          ? [
              setRow(
                t('Files on this PC'),
                t('{n} local models, {size}. Not used while Gemini writes your voice.', { n: kept.length, size: mb(size) }),
                h('button', {
                  class: 'btn',
                  type: 'button',
                  text: t('Delete them'),
                  onclick: async () => {
                    const yes = await ask({
                      title: t('Delete the local models?'),
                      text: t('{size} of downloaded models go. On this PC and Automatic need a model again before they can write.', { size: mb(size) }),
                      ok: t('Delete them'),
                      danger: true,
                    });
                    if (!yes) return;
                    const r = await api.localDelete('');
                    if (!r.ok) note(tm(r.error));
                    drawLocal();
                  },
                })
              ),
            ]
          : [])
      );
      return;
    }
    if (!info.supported) {
      body.replaceChildren(setRow(t('This PC'), t('This processor is too old for the local engine. Gemini still works.'), null));
      return;
    }
    const name = (id) => t((LOCAL_MODELS[id] || [id])[0]);
    const langName = (code) => {
      const l = window.LANGUAGES.find((x) => x[0] === code) || window.LANGUAGES.find((x) => x[0].split('-')[0] === String(code).split('-')[0]);
      return l ? l[1] : code;
    };
    const installed = info.models.filter((m) => m.installed);
    const pick = h('select', { class: 'select', 'aria-label': t('Model in use') }, [
      h('option', { value: '', text: t('Automatic, by your languages') }),
      ...installed.map((m) => h('option', { value: m.id, text: name(m.id) })),
    ]);
    pick.value = installed.some((m) => m.id === info.setting) ? info.setting : '';
    pick.onchange = () => save({ localModel: pick.value }).then(drawLocal);
    const langs = info.languages.length
      ? info.languages.map((l) => `${langName(l.code)}: ${t(LOCAL_QUALITY[l.quality], { model: name(l.model || info.inUse) })}`).join('\n')
      : t('Choose your languages under Language, and the best model for them is used.');
    // Everything Automatic needs for these languages: one model, or with
    // Bangla among others the Bangla model and Whisper, which hears the
    // language and writes the rest.
    const need = (info.needs || [info.best]).map((id) => info.models.find((m) => m.id === id)).filter(Boolean);
    const missing = need.filter((m) => !m.installed);
    const names = (list) => [...new Set(list)].map(name).join(' + ');
    const langList = info.languages.map((l) => langName(l.code)).join(', ');
    const getAll = async () => {
      for (const m of missing) {
        const job = api.localDownload(m.id);
        setTimeout(drawLocal, 150);
        const r = await job.catch((e) => ({ ok: false, error: String(e) }));
        if (!r.ok) {
          if (!r.cancelled) note(tm(r.error));
          break;
        }
      }
      drawLocal();
    };
    const fetching = info.progress && need.find((m) => m.id === info.progress.model);
    const auto = !info.setting;
    let simple;
    if (fetching) {
      const bar = h('span', { class: 'meter-bar' });
      const label = h('span', { class: 'mono hint' });
      const set = (p) => {
        if (!p) return;
        bar.style.width = `${Math.floor((p.done / p.total) * 100)}%`;
        label.textContent = `${mb(p.done)} / ${mb(p.total)}`;
      };
      set(info.progress);
      localProgressSink = set;
      simple = setRow(t('Getting ready'), t('Downloading {model}, chosen for your languages and this PC.', { model: name(fetching.id) }), h('div', { class: 'local-ctl' }, h('span', { class: 'meter' }, bar), label, h('button', { class: 'btn', type: 'button', text: t('Cancel'), onclick: () => api.localCancel() })));
    } else if (missing.length && missing.every((m) => m.fits)) {
      const size = missing.reduce((a, m) => a + m.size + m.runtime, 0);
      const picked = names(need.map((m) => m.id));
      simple = setRow(
        missing.length > 1 ? t('Downloads needed') : t('One download needed'),
        langList ? t('Vocalis picked {model} for {langs} on this PC. It is all you need.', { model: picked, langs: langList }) : t('Vocalis picked {model} for this PC. It is all you need.', { model: picked }),
        h('button', { class: 'btn primary', type: 'button', text: t('Download {size}', { size: mb(size) }), onclick: getAll })
      );
    } else if (missing.length) {
      simple = setRow(t('One download needed'), `${names(missing.map((m) => m.id))}: ${t('Needs more memory than this PC has.')} ${t('Gemini still works.')}`, null);
    } else {
      const used = [...new Set(info.languages.length ? info.languages.map((l) => l.model || info.inUse) : [info.inUse])];
      const writers = names(used);
      simple = setRow(
        t('Ready'),
        used.length > 1
          ? t('{models} write your voice: each of your languages goes to the model that writes it best.', { models: writers })
          : auto
            ? t('{model} writes your voice, chosen for your languages and this PC.', { model: writers })
            : t('{model} writes your voice, as you chose under Advanced.', { model: writers }),
        h('span', { class: 'pill-on', text: t('Ready') })
      );
    }
    if (autostart && (auto || !installed.length) && missing.length && missing.every((m) => m.fits) && !fetching) {
      getAll();
      return;
    }
    const rows = [
      setRow(
        t('This PC'),
        t('{threads} of {cores} threads, {gb} GB memory. Suggested for it: {model}.', {
          threads: info.threads,
          cores: info.cores,
          gb: info.memoryGb,
          model: name(info.recommended),
        }),
        null
      ),
      setRow(t('Model in use'), installed.length ? t('Now: {model}', { model: name(info.inUse) }) : t('Download a model below first.'), installed.length ? pick : null),
    ];
    const modelRow = (m) => {
      const [title, about] = LOCAL_MODELS[m.id] || [m.id, ''];
      const use = m.id === info.inUse;
      const ctl = h('div', { class: 'local-ctl' });
      const status = h('span', { class: 'hint local-status', role: 'status' });
      if (info.progress && info.progress.model === m.id) {
        const bar = h('span', { class: 'meter-bar' });
        const label = h('span', { class: 'mono hint' });
        const set = (p) => {
          if (!p) return;
          bar.style.width = `${Math.floor((p.done / p.total) * 100)}%`;
          label.textContent = `${mb(p.done)} / ${mb(p.total)}`;
        };
        set(info.progress);
        localProgressSink = set;
        ctl.append(h('span', { class: 'meter' }, bar), label, h('button', { class: 'btn', type: 'button', text: t('Cancel'), onclick: () => api.localCancel() }));
      } else if (!m.installed && !m.fits) {
        status.textContent = t('Needs more memory than this PC has.');
      } else if (!m.installed) {
        ctl.append(
          h('button', {
            class: 'btn' + (use ? ' primary' : ''),
            type: 'button',
            text: t('Download {size}', { size: mb(m.size + m.runtime) }),
            onclick: async () => {
              const job = api.localDownload(m.id);
              setTimeout(drawLocal, 150);
              const r = await job.catch((e) => ({ ok: false, error: String(e) }));
              if (!r.ok && !r.cancelled) note(tm(r.error));
              drawLocal();
            },
          })
        );
      } else {
        ctl.append(
          ...(use ? [h('span', { class: 'pill-on', text: t('In use') })] : []),
          h('button', {
            class: 'btn',
            type: 'button',
            text: t('Test speed'),
            onclick: async (e) => {
              e.target.disabled = true;
              status.textContent = t('Testing…');
              const r = await api.localSpeed(m.id).catch((x) => ({ ok: false, error: String(x) }));
              e.target.disabled = false;
              status.textContent = r.ok ? t('10 seconds of speech in {s} s', { s: r.seconds }) : tm(r.error);
            },
          }),
          h('button', {
            class: 'ghost icon-btn',
            type: 'button',
            title: t('Delete'),
            'aria-label': t('Delete {name}', { name: t(title) }),
            html: window.icon('trash', 14),
            onclick: async () => {
              const r = await api.localDelete(m.id);
              if (!r.ok) note(tm(r.error));
              if (S.settings.localModel === m.id) await save({ localModel: '' });
              drawLocal();
            },
          })
        );
      }
      return setRow(`${t(title)} · ${mb(m.size)}`, t(about), h('div', { class: 'local-cell' }, ctl, status), false);
    };
    const group = (title) => h('div', { class: 'local-group', text: title });
    for (const [g, title] of Object.entries(LOCAL_GROUPS)) {
      const list = info.models.filter((m) => m.group === g);
      if (list.length) rows.push(group(t(title)), ...list.map(modelRow));
    }
    rows.push(
      h(
        'p',
        { class: 'hint local-note' },
        t('Downloaded once from GitHub and Hugging Face, and checked before each use. A model for one language is used only when that language is among yours. File transcription, Ask Mode and commands still use Gemini.')
      )
    );
    const advanced = h('details', { class: 'local-advanced' }, h('summary', { text: t('Advanced: choose a model yourself') }), h('div', { class: 'rows' }, rows));
    advanced.open = localAdvancedOpen;
    advanced.addEventListener('toggle', () => (localAdvancedOpen = advanced.open));
    body.replaceChildren(simple, setRow(t('Your languages'), langs, null), advanced);
  };
  drawLocal();
  return section;
}
let localAdvancedOpen = false;

function setRow(title, sub, control, stack) {
  return h('div', { class: 'set' + (stack ? ' stack' : '') }, h('div', {}, h('div', { class: 'row-title', text: title }), sub ? h('div', { class: 'row-sub', text: sub }) : null), h('div', { class: 'ctl' + (stack ? ' left' : '') }, control));
}
function sw(value, onchange, label) {
  const b = h('button', { class: 'switch', type: 'button', role: 'switch', 'aria-checked': String(!!value), 'aria-label': label });
  b.onclick = () => {
    const v = b.getAttribute('aria-checked') !== 'true';
    b.setAttribute('aria-checked', String(v));
    onchange(v);
  };
  return b;
}
function seg(options, value, onchange) {
  const wrap = h('div', { class: 'seg', role: 'group' });
  for (const [v, l] of options) {
    wrap.append(
      h('button', {
        type: 'button',
        'aria-pressed': String(v === value),
        text: l,
        onclick: () => {
          for (const b of wrap.children) b.setAttribute('aria-pressed', 'false');
          wrap.querySelector(`[data-v="${v}"]`).setAttribute('aria-pressed', 'true');
          onchange(v);
        },
        'data-v': v,
      })
    );
  }
  return wrap;
}

// ---------- microphone order and test ----------
let micLevelSink = null;

const MIC_VERDICTS = {
  good: tl('Sounds good.'),
  quiet: tl('Very quiet. Move closer, or raise the microphone level in Windows Sound settings.'),
  loud: tl('Too loud, the sound is cut off. Lower the microphone level in Windows Sound settings.'),
  silent: tl('No sound came in. Check that this is the right microphone and that it is not muted.'),
};
const BLUETOOTH_NOTE = tl('A Bluetooth headset microphone sounds muffled, and it makes your music tinny while it is open. A wired or built-in microphone is usually clearer.');

function micRows(s) {
  let list = [...(s.micPriority || [])];
  let info = { mics: [], active: '' };
  const order = h('div', { class: 'mic-order' });
  const warn = h('p', { class: 'hint mic-warn', hidden: true });

  const change = async (next) => {
    list = next;
    await save({ micPriority: list });
    info = await api.micInfo().catch(() => info);
    paint();
  };
  const tool = (label, text, fn, disabled) => h('button', { class: 'btn mic-tool', type: 'button', text, 'aria-label': label, disabled: disabled || null, onclick: fn });

  function paint() {
    const here = new Set(info.mics.map((m) => m.name));
    const items = list.map((name, i) =>
      h(
        'div',
        { class: 'mic-item' },
        h('span', { class: 'mic-name', text: here.has(name) ? name : t('{mic} (not connected)', { mic: name }) }),
        tool(t('Move up'), '↑', () => change(list.map((_, k) => list[k === i - 1 ? i : k === i ? i - 1 : k])), i === 0),
        tool(t('Move down'), '↓', () => change(list.map((_, k) => list[k === i + 1 ? i : k === i ? i + 1 : k])), i === list.length - 1),
        tool(t('Remove'), '✕', () => change(list.filter((_, k) => k !== i)))
      )
    );
    const add = h('select', { class: 'select', 'aria-label': t('Add a microphone') }, h('option', { value: '', text: t('Add a microphone…') }));
    for (const m of info.mics) if (!list.includes(m.name) && list.length < 8) add.append(h('option', { value: m.name, text: m.name }));
    add.onchange = () => add.value && change([...list, add.value]);
    order.replaceChildren(...items, add);
    const act = info.mics.find((m) => m.name === info.active);
    warn.hidden = !act?.bluetooth;
    warn.textContent = act?.bluetooth ? `${info.active}: ${t(BLUETOOTH_NOTE)}` : '';
  }
  api
    .micInfo()
    .then((i) => {
      info = i;
      paint();
    })
    .catch(paint);

  const bar = h('span', { class: 'meter-bar' });
  const result = h('p', { class: 'hint', role: 'status' });
  const go = h('button', { class: 'btn', type: 'button', text: t('Test microphone') });
  go.onclick = async () => {
    go.disabled = true;
    result.textContent = t('Listening for a few seconds. Say something.');
    micLevelSink = (rms) => {
      bar.style.width = `${Math.min(100, Math.round(Math.sqrt(Math.max(0, rms)) * 140))}%`;
    };
    const r = await api.micTest().catch((e) => ({ ok: false, error: String(e) }));
    micLevelSink = null;
    bar.style.width = '0%';
    go.disabled = false;
    result.textContent = r.ok ? `${r.device || t('Microphone')}: ${t(MIC_VERDICTS[r.verdict] || '')}${r.bluetooth ? ` ${t(BLUETOOTH_NOTE)}` : ''}` : tm(r.error);
  };

  return [
    setRow(t('Microphone order'), t('If your first choice is not connected, the next one is used. Leave empty to use the microphone above.'), h('div', { class: 'mic-box' }, order, warn), true),
    setRow(t('Test microphone'), t('Shows the level for a few seconds. Nothing is recorded or sent.'), h('div', { class: 'mic-box' }, h('div', { class: 'btn-line' }, go, h('span', { class: 'meter' }, bar)), result), true),
  ];
}

// ---------- Settings: recording pill ----------
// Five ready-made looks and the person's own. Rust checks every colour.
let pillPresets = null;
function pillMini(look) {
  const mini = h('span', { class: 'pill-mini', 'aria-hidden': 'true' });
  mini.style.background = look.background;
  mini.style.borderRadius = look.shape === 'square' ? '5px' : '11px';
  const lamp = h('b');
  lamp.style.background = look.lamp;
  mini.append(lamp);
  for (const v of [0.35, 0.7, 0.5, 0.95, 0.45, 0.65, 0.3]) {
    const bar = h('i');
    bar.style.height = `${Math.round(v * 14)}px`;
    bar.style.background = look.text;
    mini.append(bar);
  }
  return mini;
}
const PILL_SIZES = [
  ['small', tl('Small')],
  ['normal', tl('Normal')],
  ['large', tl('Large')],
];
const PILL_PLACES = [
  ['bottom', tl('Bottom')],
  ['top', tl('Top')],
];
const PILL_SHAPES = [
  ['round', tl('Round')],
  ['square', tl('Square corners')],
];
function pillLooks() {
  const box = h('div', { class: 'pill-box' });
  const note = h('p', { class: 'hint', role: 'status' });
  const choose = async (id) => {
    await save({ pill: { preset: id } });
    paint();
  };
  const setCustom = async (part) => {
    await save({ pill: { custom: part } });
    paint();
  };
  const colour = (label, key) => {
    const input = h('input', { type: 'color', class: 'pill-colour', 'aria-label': t(label), value: S.settings.pill.custom[key] });
    input.addEventListener('change', () => setCustom({ [key]: input.value }));
    return setRow(t(label), null, input);
  };
  const paint = () => {
    const cur = S.settings.pill;
    const cards = [...(pillPresets || []).map((p) => [p.id, t(p.name), p.look]), ['custom', t('Custom'), cur.custom]];
    const grid = h(
      'div',
      { class: 'pill-looks', role: 'radiogroup', 'aria-label': t('Look of the recording pill') },
      cards.map(([id, name, look]) =>
        h(
          'button',
          { type: 'button', class: 'pill-look', role: 'radio', 'aria-checked': String(cur.preset === id), onclick: () => choose(id) },
          pillMini(look),
          h('span', { class: 'pill-look-name', text: name })
        )
      )
    );
    const own =
      cur.preset === 'custom'
        ? h(
            'div',
            { class: 'card rows pill-own' },
            colour(tl('Background'), 'background'),
            colour(tl('Text and wave'), 'text'),
            colour(tl('Recording lamp'), 'lamp'),
            setRow(t('Size'), null, seg(PILL_SIZES.map(([v, l]) => [v, t(l)]), cur.custom.size, (v) => setCustom({ size: v }))),
            setRow(t('Position'), t('Bottom or top of the screen, in the middle.'), seg(PILL_PLACES.map(([v, l]) => [v, t(l)]), cur.custom.position, (v) => setCustom({ position: v }))),
            setRow(t('Shape'), null, seg(PILL_SHAPES.map(([v, l]) => [v, t(l)]), cur.custom.shape, (v) => setCustom({ shape: v })))
          )
        : null;
    const show = h('button', { class: 'btn', type: 'button' }, ic('eye', 16), h('span', { text: t('Show a preview') }));
    show.onclick = async () => {
      const ok = await api.pillPreview().catch(() => false);
      note.textContent = ok ? t('The pill shows for a few seconds. Nothing is recorded.') : t('Finish dictating first');
    };
    box.replaceChildren(grid, own, h('div', { class: 'btn-line' }, show, note));
  };
  paint();
  if (!pillPresets) {
    api
      .pillPresets()
      .then((list) => {
        pillPresets = list;
        paint();
      })
      .catch(() => {});
  }
  return box;
}

function hotkeyButton(name) {
  const b = h('button', { class: 'hk-btn', type: 'button', title: t('Click, then press the new keys') }, keycaps(S.settings.hotkeys[name]));
  b.onclick = async () => {
    b.dataset.rec = 'true';
    b.replaceChildren(h('span', { text: t('Press the keys, then release') }));
    const combo = await api.recordHotkey();
    b.dataset.rec = 'false';
    if (combo && combo.length) {
      const hasMod = combo.some((k) => ['Ctrl', 'Alt', 'Meta'].includes(k)) || combo.some((k) => /^F\d+$/.test(k));
      if (!hasMod) note(t('Use Ctrl, Alt or Win in a shortcut so it does not block typing'));
      else {
        await save({ hotkeys: { [name]: combo } });
        note(t('Shortcut saved'));
      }
    }
    b.replaceChildren(keycaps(S.settings.hotkeys[name]));
  };
  return b;
}

function modelSelect(kind, key) {
  const sel = h('select', { class: 'select' });
  const fill = () => {
    const list = (modelLists && modelLists[kind]) || [];
    const vals = [...new Set([S.settings[key], ...list])];
    sel.replaceChildren(...vals.map((v) => h('option', { value: v, text: v })));
    sel.value = S.settings[key];
  };
  fill();
  sel.onchange = () => save({ [key]: sel.value });
  if (!modelLists && S.hasKey) {
    api.models().then((r) => {
      if (r.ok) {
        modelLists = r;
        fill();
      }
    });
  }
  return sel;
}

// ---------- Settings: writing provider ----------
// Cleanup, formatting, translation and commands can go to another provider.
// Gemini Live always does the real-time transcript.
const PROVIDERS = [
  ['gemini', 'Gemini', tl('Gemini does everything, with the key above.')],
  ['openai', 'OpenAI-compatible', tl('Any server with the OpenAI chat API: OpenAI, Groq, OpenRouter, or a model running on this PC.')],
  ['anthropic', 'Anthropic', tl('Claude writes the text. It cannot listen, so recordings still go to Gemini.')],
];
const OPENAI_PRESETS = [
  ['OpenAI', 'https://api.openai.com/v1'],
  ['Groq', 'https://api.groq.com/openai/v1'],
  ['OpenRouter', 'https://openrouter.ai/api/v1'],
  ['Ollama', 'http://localhost:11434/v1'],
  ['LM Studio', 'http://localhost:1234/v1'],
];
const MODEL_HINT = { openai: tl('For example gpt-4o-mini'), anthropic: tl('For example claude-haiku-5-5') };
let providerModels = {};

function providerName() {
  const p = S.settings.provider;
  if (p === 'anthropic') return 'Anthropic';
  if (p === 'openai') {
    try {
      return new URL(S.settings.openaiBaseUrl).host;
    } catch {
      return t('your OpenAI-compatible server');
    }
  }
  return null;
}

// Where each provider hands out keys, by the address Vocalis talks to.
function keyPage(p) {
  if (p === 'anthropic') return 'https://console.anthropic.com/settings/keys';
  const base = S.settings.openaiBaseUrl || '';
  if (base.startsWith('https://api.openai.com/')) return 'https://platform.openai.com/api-keys';
  if (base.startsWith('https://api.groq.com/')) return 'https://console.groq.com/keys';
  return null;
}
const isOpenRouter = () => S.settings.provider === 'openai' && S.settings.openaiBaseUrl === 'https://openrouter.ai/api/v1';

// One click: OpenRouter's page asks the person to allow Vocalis, and the key comes back by itself.
function openRouterButton(onDone) {
  const btn = h('button', { class: 'btn', type: 'button', text: t('Sign in with OpenRouter') });
  const cancel = h('button', { class: 'link hint', type: 'button', text: t('Cancel'), hidden: true });
  cancel.onclick = () => api.openrouterCancel();
  btn.onclick = async () => {
    btn.disabled = true;
    btn.textContent = t('Waiting for your browser…');
    cancel.hidden = false;
    let r;
    try {
      r = await api.openrouterLogin();
    } catch {
      r = { ok: false, error: 'OpenRouter did not give a key' };
    }
    btn.disabled = false;
    btn.textContent = t('Sign in with OpenRouter');
    cancel.hidden = true;
    if (!r.ok) {
      if (r.error !== 'Cancelled') note(tm(r.error));
      return;
    }
    S.providerKeys = r.providerKeys;
    S.settings = (await api.state()).settings;
    delete providerModels.openai;
    note(t('OpenRouter key saved'));
    onDone();
  };
  return h('div', { class: 'field-row' }, btn, cancel);
}

function providerKeyForm(p, onDone) {
  const input = h('input', { class: 'input', type: 'password', placeholder: t('Paste your API key'), autocomplete: 'off', spellcheck: 'false', 'aria-label': t('API key'), 'data-key-for': p });
  const page = keyPage(p);
  const err = h('p', { class: 'error-text' });
  const btn = h('button', { class: 'btn primary', type: 'button', text: t('Save key') });
  const submit = async () => {
    err.textContent = '';
    btn.disabled = true;
    btn.textContent = t('Checking');
    const r = await api.setProviderKey(p, input.value);
    btn.disabled = false;
    btn.textContent = t('Save key');
    if (!r.ok) {
      err.textContent = tm(r.error);
      return;
    }
    input.value = '';
    S.providerKeys = r.providerKeys;
    if (r.models && r.models.length) providerModels[p] = r.models;
    note(t('Key saved'));
    onDone();
  };
  btn.onclick = submit;
  input.addEventListener('keydown', (e) => e.key === 'Enter' && submit());
  const get = page ? h('button', { class: 'link hint gap-top', type: 'button', text: t('Get a key'), onclick: () => openKeyPage(p, page) }) : null;
  const signIn = p === 'openai' && isOpenRouter() ? h('div', { class: 'gap-top' }, openRouterButton(onDone)) : null;
  return h('div', { class: 'full' }, h('div', { class: 'field-row' }, input, btn), err, get, signIn);
}

function providerKeyRow(p, redraw) {
  const hint = (S.providerKeys || {})[p];
  const sub = p === 'openai' ? t('A server on this PC may need none.') + ' ' : '';
  if (!hint) return setRow(t('API key'), sub + (S.encryption ? t('Encrypted with your Windows account.') : t('Kept in memory until you quit.')), providerKeyForm(p, redraw), true);
  return setRow(
    t('API key'),
    S.encryption ? t('Encrypted with your Windows account.') : t('Kept in memory until you quit.'),
    h(
      'ul',
      { class: 'key-list' },
      h(
        'li',
        { class: 'active' },
        h('span', { class: 'key-state' }, ic('check', 16), h('span', { class: 'mono', text: hint })),
        h('button', {
          class: 'ghost icon-btn',
          type: 'button',
          'aria-label': t('Remove key {key}', { key: hint }),
          html: window.icon('x', 16),
          onclick: async () => {
            const r = await api.removeProviderKey(p);
            S.providerKeys = r.providerKeys;
            delete providerModels[p];
            redraw();
          },
        })
      )
    ),
    true
  );
}

/// A text box saved when it changes. Values the app refuses are put back.
function textSetting(key, attrs, refuse, onSaved) {
  const input = h('input', { class: 'input', spellcheck: 'false', autocomplete: 'off', value: S.settings[key], ...attrs });
  input.addEventListener('change', async () => {
    const want = input.value.trim();
    const saved = (await save({ [key]: want }))[key];
    input.value = saved;
    if (saved !== want.replace(/\/+$/, '')) note(refuse);
    else note(t('Saved'));
    if (onSaved) await onSaved();
  });
  return input;
}

function providerModelInput(p, key) {
  const id = `models-${p}`;
  const list = h('datalist', { id });
  const fill = () => list.replaceChildren(...(providerModels[p] || []).map((m) => h('option', { value: m })));
  fill();
  const canList = (S.providerKeys || {})[p] || p === 'openai';
  if (!providerModels[p] && canList) {
    api.providerModels(p).then((r) => {
      if (r.ok) {
        providerModels[p] = r.models;
        fill();
      }
    });
  }
  return h('div', { class: 'full' }, textSetting(key, { placeholder: MODEL_HINT[p] && t(MODEL_HINT[p]), list: id, 'aria-label': t('Model') }, t('Use the model name the provider gives, without spaces')), list);
}

function providerSection() {
  const wrap = h('section', { class: 'section' });
  const draw = () => {
    const s = S.settings;
    const p = s.provider;
    const rows = [
      setRow(
        t('Writing provider'),
        null,
        h(
          'div',
          {},
          seg(
            PROVIDERS.map(([v, l]) => [v, l]),
            p,
            async (v) => {
              await save({ provider: v });
              draw();
            }
          ),
          h('p', { class: 'engine-desc', text: t(PROVIDERS.find((x) => x[0] === p)[2]) })
        ),
        true
      ),
    ];
    if (!isOpenRouter()) {
      rows.push(setRow(t('OpenRouter in one click'), t('Allow Vocalis on OpenRouter and the key comes back by itself. OpenRouter then writes your text with one of its many models; Gemini still listens.'), openRouterButton(draw)));
    }
    if (p === 'openai') {
      // A saved key is forgotten when the address changes, so it never reaches another server.
      const addressChanged = async () => {
        delete providerModels.openai;
        S.providerKeys = (await api.state()).providerKeys;
        draw();
      };
      const url = textSetting('openaiBaseUrl', { placeholder: 'https://api.openai.com/v1', 'aria-label': t('Base URL'), type: 'url' }, 'Use an https:// address, or http:// only for a server on this PC', addressChanged);
      const presets = h(
        'div',
        { class: 'field-row gap-top' },
        OPENAI_PRESETS.map(([name, u]) =>
          h('button', {
            class: 'ghost small',
            type: 'button',
            text: name,
            onclick: async () => {
              await save({ openaiBaseUrl: u });
              await addressChanged();
            },
          })
        )
      );
      rows.push(
        setRow(t('Base URL'), t('The address before /chat/completions. Changing it removes the saved key.'), h('div', { class: 'full' }, url, presets), true),
        setRow(t('Model'), t('The model that writes the text.'), providerModelInput('openai', 'openaiModel'), true),
        providerKeyRow('openai', draw),
        setRow(t('Send recordings too'), t('Only for a model that accepts audio input. Otherwise Gemini listens to recordings.'), sw(s.openaiAudio, (v) => save({ openaiAudio: v }), t('Send recordings to this provider')))
      );
    } else if (p === 'anthropic') {
      rows.push(setRow(t('Model'), t('The Claude model that writes the text.'), providerModelInput('anthropic', 'anthropicModel'), true), providerKeyRow('anthropic', draw));
    }
    wrap.replaceChildren(
      h('div', { class: 'section-head' }, h('h2', { text: t('Writing') })),
      h('div', { class: 'card rows' }, rows),
      h('p', { class: 'hint gap-top', text: t('Real-time transcription always uses Gemini Live, so Vocalis still needs a Gemini key.') })
    );
    if (wrap.classList.contains('foldable')) markFold(wrap);
  };
  draw();
  return wrap;
}

// ---------- Settings: folding sections ----------
// Each section shows only its title until it is opened, so the one needed is
// a click away instead of a long scroll. Open ones stay open while Vocalis runs.
const openSettings = new Set();
function markFold(section) {
  const h2 = section.querySelector(':scope > .section-head > h2');
  if (!h2) return;
  const open = openSettings.has(h2.textContent);
  section.classList.toggle('collapsed', !open);
  h2.setAttribute('role', 'button');
  h2.tabIndex = 0;
  h2.setAttribute('aria-expanded', String(open));
}
function foldSections(nodes) {
  for (const el of nodes) {
    if (el instanceof HTMLElement && el.classList.contains('section') && el.querySelector(':scope > .section-head > h2')) {
      el.classList.add('foldable');
      markFold(el);
    }
  }
  return nodes;
}
function toggleFold(h2) {
  const key = h2.textContent;
  if (openSettings.has(key)) openSettings.delete(key);
  else openSettings.add(key);
  markFold(h2.closest('.section.foldable'));
}
const FOLD_HEAD = '.section.foldable > .section-head > h2';
/** Opens Settings with one section unfolded and in view. */
function goSettings(title) {
  openSettings.add(title);
  go('settings');
  const h2 = [...$view.querySelectorAll(FOLD_HEAD)].find((x) => x.textContent === title);
  if (h2) h2.scrollIntoView({ block: 'start' });
}
$view.addEventListener('click', (e) => {
  const h2 = e.target.closest(FOLD_HEAD);
  if (h2) toggleFold(h2);
});
$view.addEventListener('keydown', (e) => {
  if (e.key !== 'Enter' && e.key !== ' ') return;
  const h2 = e.target.closest && e.target.closest(FOLD_HEAD);
  if (!h2) return;
  e.preventDefault();
  toggleFold(h2);
});

function settings() {
  const s = S.settings;
  const allOpen = h('button', { class: 'btn ghost', type: 'button', text: t('Open all') });
  allOpen.onclick = () => {
    const sections = [...$view.querySelectorAll('.section.foldable')];
    const open = sections.some((x) => x.classList.contains('collapsed'));
    for (const x of sections) {
      const key = x.querySelector(':scope > .section-head > h2').textContent;
      if (open) openSettings.add(key);
      else openSettings.delete(key);
      markFold(x);
    }
    allOpen.textContent = open ? t('Close all') : t('Open all');
  };
  const out = [pageHead(t('Settings'), t('Open a section to see its settings.'), allOpen)];

  // API keys: the one in use first in line; when it runs out of quota or stops
  // working, Vocalis moves on to the next, round robin.
  let adding = false;
  const keys = S.keys || [];
  const keyList = h(
    'div',
    { class: 'full' },
    h(
      'ul',
      { class: 'key-list' },
      keys.map((k, i) =>
        h(
          'li',
          { class: k.active ? 'active' : '' },
          h('span', { class: 'key-state' }, ic(k.active ? 'check' : 'key-round', 16), h('span', { class: 'mono', text: k.hint })),
          k.active ? h('span', { class: 'tag', text: t('In use') }) : h('span', { class: 'tag muted', text: t('Backup {n}', { n: i + 1 }) }),
          h('button', {
            class: 'ghost icon-btn',
            type: 'button',
            'aria-label': t('Remove key {key}', { key: k.hint }),
            html: window.icon('x', 16),
            onclick: async () => {
              if (keys.length === 1 && !(await ask({ title: t('Remove your only key?'), text: t('Dictation stops until you add one.'), ok: t('Remove'), danger: true }))) return;
              const r = await api.removeKey(i);
              Object.assign(S, { hasKey: r.hasKey, keyHint: r.keyHint, keys: r.keys });
              renderChrome();
              render(true);
            },
          })
        )
      )
    ),
    h('div', { class: 'key-add' })
  );
  const addSlot = keyList.querySelector('.key-add');
  const showAdd = () => {
    addSlot.replaceChildren(
      adding
        ? keyForm(() => render(), true)
        : h('button', {
            class: 'btn',
            type: 'button',
            html: window.icon('plus', 16) + '<span>' + t('Add another key') + '</span>',
            disabled: keys.length >= 10,
            onclick: () => {
              adding = true;
              showAdd();
              addSlot.querySelector('input')?.focus();
            },
          })
    );
  };
  showAdd();
  const keyBlock = S.hasKey ? keyList : null;
  out.push(
    h(
      'section',
      { class: 'section first' },
      h('div', { class: 'section-head' }, h('h2', { text: 'Gemini' })),
      h(
        'div',
        { class: 'card rows' },
        S.hasKey
          ? setRow(
              keys.length > 1 ? t('API keys ({n})', { n: keys.length }) : t('API key'),
              (S.encryption ? t('Encrypted with your Windows account.') : t('Kept in memory until you quit.')) + ' ' +
                t('Add more keys and Vocalis switches to the next one by itself when a key runs out of quota or stops working.'),
              keyBlock,
              true
            )
          : setRow(
              t('API key'),
              null,
              h('div', { class: 'full' }, keyForm(() => refreshState(true)), h('button', { class: 'link hint gap-top', type: 'button', text: t('Get a free key from Google AI Studio'), onclick: () => openKeyPage('gemini', 'https://aistudio.google.com/apikey') })),
              true
            ),
        setRow(
          t('Engine'),
          null,
          h(
            'div',
            {},
            seg(
              ENGINES.map(([v, l]) => [v, t(l)]),
              s.engine,
              async (v) => {
                await save({ engine: v });
                desc.textContent = t(ENGINES.find((e) => e[0] === v)[2]);
              }
            ),
            (desc = h('p', { class: 'engine-desc', text: t(ENGINES.find((e) => e[0] === s.engine)[2]) }))
          ),
          true
        ),
        setRow(t('Real-time model'), t('Streams your voice while you speak.'), modelSelect('live', 'liveModel')),
        setRow(t('Writing model'), s.provider === 'gemini' ? t('Cleans up, formats, translates and runs commands. Lite models answer fastest.') : t('Listens to recordings when the writing provider does not.'), modelSelect('text', 'textModel'))
      )
    )
  );
  out.push(speechSection());
  out.push(providerSection());

  // Language: every language Gemini knows, searchable. Up to 8 can be
  // chosen; with none chosen Vocalis detects the language each time.
  const MAX_LANGS = 8;
  const langName = (code) => {
    const l = window.LANGUAGES.find((x) => x[0] === code) || window.LANGUAGES.find((x) => x[0].split('-')[0] === String(code).split('-')[0]);
    return l ? l[1] : code;
  };
  const chips = h('div', { class: 'lang-chips' });
  const search = h('input', { class: 'input', type: 'search', placeholder: t('Search 100+ languages: Bengali, हिन्दी, Español…'), 'aria-label': t('Search languages') });
  const results = h('div', { class: 'lang-results', role: 'listbox', 'aria-label': t('Languages') });
  const setLangs = async (list) => {
    await save({ languages: list });
    drawChips();
    drawResults();
  };
  const drawChips = () => {
    const sel = S.settings.languages;
    chips.replaceChildren(
      ...(sel.length
        ? sel.map((code) =>
            h(
              'span',
              { class: 'word' },
              h('span', { text: langName(code) }),
              h('button', { type: 'button', 'aria-label': t('Remove {word}', { word: langName(code) }), html: window.icon('x', 14), onclick: () => setLangs(sel.filter((c) => c !== code)) })
            )
          )
        : [h('span', { class: 'muted-line', text: t('None chosen: Vocalis detects the language every time.') })])
    );
  };
  const drawResults = () => {
    const q = search.value.trim().toLowerCase();
    const sel = S.settings.languages;
    const list = window.LANGUAGES.filter((l) => !q || l[1].toLowerCase().includes(q) || l[2].toLowerCase().includes(q) || l[0].toLowerCase().startsWith(q)).slice(0, q ? 40 : 200);
    results.replaceChildren(
      ...list.map(([code, name, native]) => {
        const on = sel.includes(code);
        return h(
          'button',
          {
            type: 'button',
            class: 'lang-opt',
            role: 'option',
            'aria-selected': String(on),
            onclick: () => {
              if (on) return setLangs(sel.filter((c) => c !== code));
              if (sel.length >= MAX_LANGS) return note(t('Pick up to {n} languages', { n: MAX_LANGS }));
              setLangs([...sel, code]);
            },
          },
          h('span', { class: 'lang-name', text: name }),
          native !== name ? h('span', { class: 'lang-native', text: native }) : null,
          on ? ic('check', 14) : null
        );
      }),
      list.length ? null : h('div', { class: 'muted-line', text: t('No language by that name.') })
    );
  };
  search.addEventListener('input', debounce(drawResults, 80));
  drawChips();
  drawResults();

  // Languages Vocalis has heard this person use.
  const heard = Object.entries((S.stats && S.stats.languages) || {})
    .filter(([, n]) => n > 0)
    .sort((a, b) => b[1] - a[1])
    .slice(0, 6);
  const heardRow = heard.length
    ? h(
        'div',
        { class: 'heard' },
        h('span', { text: t('Heard in your dictations: ') + heard.map(([c, n]) => `${langName(c).replace(/\s*\(.*\)$/, '')} (${n})`).join(', ') }),
        !S.settings.languages.length
          ? h('button', {
              class: 'btn',
              type: 'button',
              text: t('Use these'),
              onclick: async () => {
                const codes = heard
                  .slice(0, MAX_LANGS)
                  .map(([c]) => (window.LANGUAGES.find((x) => x[0].split('-')[0] === c) || [c])[0]);
                await setLangs(codes);
                render(true);
              },
            })
          : null
      )
    : null;
  const langBoxes = h('div', { class: 'lang-picker' }, chips, search, results, heardRow);
  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Language') })),
      h(
        'div',
        { class: 'card rows' },
        setRow(
          t('App language'),
          t('Menus, buttons and messages. It doesn’t change the language you dictate in.'),
          seg(S.uiLanguages || [['en', 'English']], s.uiLanguage || 'en', async (v) => {
            await save({ uiLanguage: v });
            await I18N.load();
            renderChrome();
            render(true);
          })
        ),
        setRow(t('Languages you speak'), t('Choose the languages you dictate in, up to eight. Vocalis then catches speech that comes out in the wrong language (Bengali written in Hindi letters, Spanish spelled like English) and rechecks it against your recording. Without a choice it detects any language by itself and learns which ones you use.'), langBoxes, true),
        setRow(
          t('Write the result in'),
          t('Speak in one language and get another. Banglish, Hinglish and Roman Urdu write Bengali, Hindi and Urdu in Latin letters.'),
          seg(OUTPUTS.map(([v, l]) => [v, t(l)]), s.outputLanguage, (v) => save({ outputLanguage: v }))
        ),
        setRow(t('Bangla: address people as'), t('Keeps one form in Bangla text even when you say another. Each Mode can choose its own.'), seg([['', t('As said')], ...BN_ADDRESS], s.bnAddress || '', (v) => save({ bnAddress: v }))),
        setRow(t('Bangla: চলিত or সাধু'), null, seg([['', t('As said')], ...BN_FORMS], s.bnForm || '', (v) => save({ bnForm: v }))),
        setRow(t('English words inside Bangla or Hindi'), t('For example meeting: kept as meeting, written মিটিং, or translated.'), seg([['', t('In English letters')], ...ENGLISH_WORDS.map(([v, l]) => [v, t(l)])], s.englishWords || '', (v) => save({ englishWords: v }))),
        setRow(t('Clean up my speech'), t('Remove filler words, apply corrections like “no wait, 4 PM”, fix punctuation.'), sw(s.cleanup, (v) => save({ cleanup: v }), t('Clean up my speech')))
      )
    )
  );

  // Shortcuts
  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Shortcuts') }), h('span', { class: 'hint', text: t('Click a shortcut to change it') })),
      h(
        'div',
        { class: 'card rows' },
        setRow(t('Dictate'), t('Hold, speak, release.'), hotkeyButton('dictate')),
        setRow(t('Hands-free'), t('Or double-tap the Dictate shortcut. Press Dictate once to stop.'), hotkeyButton('handsFree')),
        setRow(t('Command'), t('Edit selected text or write something new by voice.'), hotkeyButton('command')),
        setRow(t('Take back by voice'), t('Say only “scratch that” or “মুছে দাও” to remove your last dictation, as Fix last does: only in the same app, and only if you have not typed since. In a longer sentence the words are typed as usual.'), sw(s.voiceCommands !== false, (v) => save({ voiceCommands: v }), t('Take back by voice'))),
        setRow(t('Commands inside dictation'), t('Start a dictation with “Vocalis,” and the rest is a command, as with the Command shortcut: “Vocalis, make this more formal.” Only at the very start. Off: “Vocalis” is typed like any word.'), sw(!!s.inlineCommands, (v) => save({ inlineCommands: v }), t('Commands inside dictation'))),
        setRow(t('Press once to start, again to stop'), t('Instead of holding Dictate. Command is still held while you speak.'), sw(s.toggleMode, (v) => save({ toggleMode: v }), t('Press once to start, again to stop'))),
        setRow(t('Paste last dictation'), t('Types your last dictation again wherever the cursor is.'), h('span', { class: 'kbd-static', text: 'Alt + Shift + Z' }))
      )
    )
  );

  // Microphone & behaviour
  const mic = h('select', { class: 'select' }, h('option', { value: 'default', text: t('System default') }));
  mic.value = s.micDeviceId;
  mic.onchange = () => save({ micDeviceId: mic.value });
  api
    .mics()
    .then((names) => {
      for (const n of names) mic.append(h('option', { value: n, text: n }));
      mic.value = s.micDeviceId;
      if (mic.value !== s.micDeviceId) mic.value = 'default';
    })
    .catch(() => {});

  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Dictation') })),
      h(
        'div',
        { class: 'card rows' },
        setRow(t('Microphone'), null, mic),
        ...micRows(s),
        setRow(
          t('Voice check'),
          t('Read two short paragraphs, one Bangla and one English. Vocalis checks your microphone and language, and remembers words it got wrong.'),
          h('button', { class: 'btn', type: 'button', text: t('Start voice check'), onclick: () => api.openSetup() })
        ),
        setRow(t('Show words while I speak'), t('A small caption above the recording pill.'), sw(s.livePreview, (v) => save({ livePreview: v }), t('Show words while I speak'))),
        setRow(
          t('Type while I speak'),
          t('Each sentence is typed as soon as you pause, with Gemini or with this PC writing your voice, so a long dictation is mostly in by the time you stop.'),
          sw(s.streamTyping, (v) => save({ streamTyping: v }), t('Type while I speak'))
        ),
        setRow(
          t('Stop hands-free when I go quiet'),
          t('Ends a hands-free recording after this long without speech. Hold-to-talk is not affected.'),
          seg(
            [
              [0, t('Off')],
              [3, '3 s'],
              [5, '5 s'],
              [10, '10 s'],
              [20, '20 s'],
            ],
            s.silenceStopSeconds,
            (v) => save({ silenceStopSeconds: v })
          )
        ),
        pauseRow(),
        setRow(t('Sound cues'), t('A soft tick when recording starts and stops.'), sw(s.sounds, (v) => save({ sounds: v }), t('Sound cues'))),
        setRow(t('Mute other sound while I dictate'), t('Silences music and videos while recording, so they do not end up in your text.'), sw(s.muteAudio, (v) => save({ muteAudio: v }), t('Mute other sound while I dictate'))),
        setRow(t('Add a space after each dictation'), t('So the next sentence does not run into this one.'), sw(s.trailingSpace, (v) => save({ trailingSpace: v }), t('Trailing space'))),
        setRow(
          t('Insert text by'),
          t('Typing goes straight to the cursor and never touches your clipboard. Pasting is used automatically where typing is blocked, such as apps running as administrator.'),
          seg(
            [
              ['type', t('Typing it')],
              ['paste', t('Pasting it')],
            ],
            s.insertMethod,
            (v) => save({ insertMethod: v })
          )
        ),
        setRow(t('Restore my clipboard after pasting'), t('When Vocalis has to paste, it puts back what you had copied.'), sw(s.restoreClipboard, (v) => save({ restoreClipboard: v }), t('Restore clipboard'))),
        setRow(t('Copy when there is nowhere to type'), t('If the window in front has no text box, Vocalis copies the text for you to paste instead of typing into nothing. It never types a dictation into a password field.'), sw(s.typingGuard, (v) => save({ typingGuard: v }), t('Copy when there is nowhere to type'))),
        setRow(t('Numbers in Bangla text'), t('Spoken amounts, dates, times and phone numbers become digits, for example পাঁচশো টাকা → ৫০০ টাকা. Small counts such as একটা stay words.'), seg([['bn', t('Bangla digits ১২৩')], ['en', t('English digits 123')], ['off', t('As said')]], s.bnNumbers || 'bn', (v) => save({ bnNumbers: v }))),
        setRow(t('Question marks from your tone'), t('When your voice rises at the end, as in “You’re coming tomorrow?”, a sentence that can be a question gets a question mark, even without a question word. Worked out on your PC from the recording. Off by default.'), sw(!!s.questionTone, (v) => save({ questionTone: v }), t('Question marks from your tone'))),
        setRow(t('Use the text around the cursor'), t('Sends up to 300 characters before the cursor and 100 after it to Gemini with each dictation, so the new text continues your sentence: no capital letter mid-sentence, names spelled the same way. Never from password fields, terminals or password managers. Off by default.'), sw(s.fieldContext, (v) => save({ fieldContext: v }), t('Use the text around the cursor'))),
        setRow(t('Start with Windows'), t('Runs quietly in the tray.'), sw(s.launchAtLogin, (v) => save({ launchAtLogin: v }), t('Start with Windows')))
      )
    )
  );

  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Recording pill') }), h('span', { class: 'hint', text: t('Five ready-made looks, or your own') })),
      pillLooks()
    )
  );

  // Updates
  const updateCtl = h('div', { class: 'update-ctl' });
  updateBox = updateCtl;
  paintUpdate();
  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Updates') })),
      h(
        'div',
        { class: 'card rows' },
        setRow(
          t('Install updates automatically'),
          t('Vocalis checks for a new version every few hours, installs it when you are not dictating and starts again in the tray. Every update is signed, and Vocalis checks the signature before installing it.'),
          sw(s.autoUpdate, (v) => save({ autoUpdate: v }), t('Install updates automatically'))
        ),
        setRow(`Vocalis ${S.version}`, null, updateCtl)
      )
    )
  );

  // Privacy
  const retention = h('select', { class: 'select' }, [7, 30, 90, 365, 0].map((d) => h('option', { value: String(d), text: d ? t('{n} days', { n: d }) : t('Forever') })));
  retention.value = String(s.historyRetentionDays);
  retention.onchange = () => save({ historyRetentionDays: Number(retention.value) });
  const audioDays = h('select', { class: 'select' }, [1, 3, 7, 14, 30, 90].map((d) => h('option', { value: String(d), text: d === 1 ? t('1 day') : t('{n} days', { n: d }) })));
  audioDays.value = String(s.audioRetentionDays);
  audioDays.onchange = () => save({ audioRetentionDays: Number(audioDays.value) });

  // Scripts and AI agents
  const la = S.localApi || {};
  const q = (p) => `"${p}"`;
  const snippet = (text) =>
    h('div', { class: 'snippet-row' }, h('code', { class: 'snippet', text }), h('button', { class: 'ghost icon-btn', type: 'button', title: t('Copy'), 'aria-label': t('Copy'), html: window.icon('copy', 14), onclick: () => api.copy(text).then(() => note(t('Copied'))) }));
  const agentRows = [];
  if (s.localApi && la.exe) {
    agentRows.push(
      setRow(t('Command line'), t('Records once with the pill showing and prints the text. vocalis help lists the options.'), snippet(`& ${q(la.cmd || la.exe)} listen --until-silence`), true),
      setRow('Claude Code', t('Adds Vocalis as an MCP server, with the tools dictate_once and transcribe_file.'), snippet(`claude mcp add vocalis -- ${q(la.exe)} mcp`), true),
      setRow(t('Other MCP apps'), t('For Claude Desktop, Cursor and others: add this to their MCP settings.'), snippet(JSON.stringify({ mcpServers: { vocalis: { command: la.exe, args: ['mcp'] } } })), true)
    );
  }
  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Scripts and AI agents') })),
      h(
        'div',
        { class: 'card rows' },
        setRow(t('Local access for scripts and AI agents'), t('Lets the Vocalis command line and AI agents on this PC ask for one dictation or a file’s transcript. Only programs on this PC can use it, with a key that changes every time Vocalis starts; web pages cannot. Your history and settings are never shared. Off by default.'), sw(!!s.localApi, (v) => save({ localApi: v }).then(() => api.state()).then((st) => { S.localApi = st.localApi; render(); }), t('Local access for scripts and AI agents'))),
        ...agentRows
      )
    )
  );

  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Privacy') })),
      h(
        'div',
        { class: 'card rows' },
        setRow(
          t('Keep recordings'),
          t('So you can retry a dictation. Encrypted with AES-256 on this PC and never uploaded anywhere except to Gemini when you retry.'),
          seg(
            [
              ['all', t('All')],
              ['failed', t('Failed only')],
              ['off', t('Off')],
            ],
            s.keepAudio,
            (v) => save({ keepAudio: v })
          )
        ),
        setRow(t('Delete recordings after'), null, audioDays),
        setRow(t('Keep history'), t('Failed dictations are always kept until you retry or delete them.'), sw(s.historyEnabled, (v) => save({ historyEnabled: v }), t('Keep history'))),
        setRow(t('Lock History with Windows Hello'), t('Face, fingerprint or PIN before History opens, against someone at your unlocked PC. It stays open for 15 minutes, or until you close the window. A convenience, not a security boundary: History is encrypted for your Windows account either way.'), sw(!!s.historyLock, async (v) => {
          // Turning it on needs Windows Hello to work; turning it off needs it to pass.
          const r = await api.historyUnlock(v).catch((e) => ({ ok: false, error: String(e) }));
          if (r.ok) {
            await save({ historyLock: v });
            S.historyOpen = !v;
          } else if (r.error !== 'Cancelled') {
            await ask({ title: t('Windows Hello'), text: tm(r.error), cancel: null });
          }
          render(true);
        }, t('Lock History with Windows Hello'))),
        setRow(t('Delete history after'), null, retention),
        ...backupRows(),
        ...syncRows(),
        setRow(
          t('Erase all data'),
          t('API key, history, recordings, dictionary, snippets and settings.'),
          h('button', {
            class: 'btn danger',
            type: 'button',
            text: t('Erase'),
            onclick: async () => {
              if (await api.eraseAll()) {
                modelLists = null;
                await refreshState(true);
                go('home');
              }
            },
          })
        )
      )
    )
  );
  out.push(diagnosticsSection());
  out.push(labSection());
  const other = providerName();
  out.push(h('p', { class: 'hint footnote', text: S.settings.speechEngine === 'local' ? t('Vocalis {v}. Your voice is written on this PC and never leaves it; only the text goes to {provider} with your own key. Nothing passes through any other server; update checks only ask GitHub for the newest version.', { v: S.version, provider: other || 'Gemini' }) : other ? t('Vocalis {v}. Audio goes straight from this PC to Google’s Gemini API with your own key, and text to {provider} with yours. Nothing passes through any other server; update checks only ask GitHub for the newest version.', { v: S.version, provider: other }) : t('Vocalis {v}. Audio goes straight from this PC to Google’s Gemini API with your own key. Nothing passes through any other server; update checks only ask GitHub for the newest version.', { v: S.version }) }));
  foldSections(out);
  if (!out.some((x) => x instanceof HTMLElement && x.classList.contains('collapsed'))) allOpen.textContent = t('Close all');
  return out;
}

// ---------- diagnostics ----------
const DIAG_ROWS = [
  ['key', tl('API key'), tl('Gemini accepts the key you saved.')],
  ['model', tl('Models'), tl('The live and text models you chose are available.')],
  ['mic', tl('Microphone'), tl('A microphone is connected.')],
  ['hook', tl('Shortcut hook'), tl('Windows delivers your shortcut keys to Vocalis. If it stops, Vocalis installs it again by itself.')],
];
const DIAG_STATE = { ok: tl('Working'), bad: tl('Problem'), unknown: tl('Not tested') };

// ---------- word differences ----------
/** Where `got` differs from `ref`, word by word, case and punctuation aside:
 *  [{ w, op }] with op 'same', 'add' (a word `got` added or changed) or 'del'
 *  (a word of `ref` that `got` left out). */
function wordDiff(ref, got) {
  const split = (x) => (x || '').split(/\s+/).filter(Boolean);
  const a = split(ref);
  const b = split(got);
  const key = (w) => w.toLowerCase().replace(/[\p{P}\p{S}]/gu, '');
  const ka = a.map(key);
  const kb = b.map(key);
  const n = a.length;
  const m = b.length;
  // Too long to compare word by word: show the text unmarked.
  if (n * m > 1000000) return b.map((w) => ({ w, op: 'same' }));
  const L = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
  for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) L[i][j] = ka[i] === kb[j] ? L[i + 1][j + 1] + 1 : Math.max(L[i + 1][j], L[i][j + 1]);
  const ops = [];
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (ka[i] === kb[j]) {
      ops.push({ w: b[j], op: 'same' });
      i++;
      j++;
    }
    else if (L[i + 1][j] >= L[i][j + 1]) ops.push({ w: a[i++], op: 'del' });
    else ops.push({ w: b[j++], op: 'add' });
  }
  while (i < n) ops.push({ w: a[i++], op: 'del' });
  while (j < m) ops.push({ w: b[j++], op: 'add' });
  return ops;
}

/** `got`, with what differs from `ref` marked. */
function diffView(ref, got) {
  const el = h('div', { class: 'diff' });
  wordDiff(ref, got).forEach((o, k) => {
    if (k) el.append(' ');
    el.append(o.op === 'same' ? o.w : h(o.op === 'add' ? 'ins' : 'del', { text: o.w }));
  });
  return el;
}

const DIFF_KEY = tl('Marked words differ from your text; struck-out words are missing.');

// ---------- run a dictation again ----------
/** History: runs one dictation again with another style or model and shows
 *  the result beside the text it has now. Nothing is typed or saved. */
function startRerun(e, mount) {
  if (mount.querySelector('.rerun')) return;
  const gemini = S.settings.provider === 'gemini';
  let style = STYLE_NAMES[e.style] ? e.style : STYLE_NAMES[S.settings.defaultStyle] ? S.settings.defaultStyle : 'auto';
  let model = '';
  const styleSel = h('select', { class: 'select', 'aria-label': t('Writing style') }, Object.entries(STYLE_NAMES).map(([v, l]) => h('option', { value: v, text: t(l) })));
  styleSel.value = style;
  styleSel.onchange = () => (style = styleSel.value);
  const agree = h('input', { type: 'checkbox' });
  const consent = h('span', { text: t('Checking the cost…') });
  const go = h('button', { class: 'btn primary', type: 'button', disabled: true }, ic('git-compare', 14), h('span', { text: t('Run again') }));
  const closeBtn = h('button', { class: 'btn', type: 'button', text: t('Close') });
  const msg = h('p', { class: 'hint', role: 'status' });
  const result = h('div', { class: 'compare-out' });
  const box = h(
    'div',
    { class: 'fix rerun' },
    h(
      'div',
      { class: 'rerun-pick' },
      h('label', {}, h('span', { class: 'hint', text: t('Writing style') }), styleSel),
      gemini ? h('label', {}, h('span', { class: 'hint', text: t('Writing model') }), modeModelSelect('', (v) => (model = v))) : null
    ),
    h('label', { class: 'check' }, agree, consent),
    h('div', { class: 'btn-line' }, go, closeBtn),
    msg,
    result
  );
  mount.append(box);
  agree.onchange = () => (go.disabled = !agree.checked);
  api.rerunPlan(e.id).then((p) => {
    if (!p.ok) {
      consent.textContent = tm(p.error);
      agree.disabled = true;
      return;
    }
    const usd = p.usd < 0.01 ? t('under 1 cent') : t('about ${usd}', { usd: p.usd.toFixed(2) });
    const who = gemini ? 'Gemini' : t('your AI provider');
    consent.textContent =
      p.calls > 1
        ? t('Send this dictation to {who} again: about {calls} requests, {usd} on a paid plan (nothing on a free key).', { who, calls: p.calls, usd })
        : t('Send this dictation to {who} again: one request, {usd} on a paid plan (nothing on a free key).', { who, usd });
  });
  closeBtn.onclick = () => {
    box.remove();
    if (listStale) refreshList();
  };
  go.onclick = async () => {
    go.disabled = true;
    msg.textContent = t('Writing…');
    let r;
    try {
      r = await api.rerun(e.id, style, model, agree.checked);
    } catch {
      r = { ok: false, error: t('Something went wrong') };
    }
    go.disabled = !agree.checked;
    if (!r.ok) return void (msg.textContent = tm(r.error));
    msg.textContent = '';
    const label = [t(STYLE_NAMES[r.style] || r.style), r.model || null].filter(Boolean).join(' · ');
    result.replaceChildren(
      h(
        'div',
        { class: 'compare' },
        h('div', {}, h('h3', { text: t('Now') }), h('div', { class: 'diff', text: e.text })),
        h(
          'div',
          {},
          h('h3', {}, label, ' ', h('button', { class: 'ghost icon-btn', type: 'button', title: t('Copy'), 'aria-label': t('Copy'), html: window.icon('copy', 14), onclick: () => api.copy(r.text).then(() => note(t('Copied'))) })),
          diffView(e.text, r.text)
        )
      ),
      h('p', { class: 'hint', text: t(DIFF_KEY) + ' ' + t('Nothing was typed or saved.') })
    );
  };
}

// ---------- quality lab ----------
let labProgressSink = null;
/** The lab's last run, kept while Vocalis is open so the page can be left
 *  and opened again. Never saved. */
const labRun = { running: false, progress: '', result: null };

const LAB_ENGINES = {
  hybrid: [tl('Live words, tidied up'), tl('The default.')],
  audio: [tl('Listen to the recording'), tl('Slower, can catch what the live words missed.')],
  'live-raw': [tl('Live words only'), tl('No tidy-up at all.')],
  local: [tl('On this PC'), tl('The local model writes the recording; only its text is tidied.')],
};

/** Settings: what the lab is, and the way into it. */
function labSection() {
  return h(
    'section',
    { class: 'section' },
    h('div', { class: 'section-head' }, h('h2', { text: t('Quality Lab') })),
    h(
      'div',
      { class: 'lab' },
      h('p', { class: 'hint', text: t('Compares the ways Vocalis can write your words, using dictations you corrected in History, and shows each dictation with the differences marked.') }),
      h('div', { class: 'btn-line' }, h('button', { class: 'btn', type: 'button', onclick: () => go('lab') }, ic('maximize-2', 14), h('span', { text: t('Open Quality Lab') })))
    )
  );
}

/** The Quality Lab page. */
function lab() {
  const body = h('div', { class: 'lab' });
  const out = h('div', { class: 'lab-out', role: 'status' });
  let plan = null;
  const pct = (v) => `${(v * 100).toFixed(1)}%`;

  const paintResults = (r) => {
    if (!r) return out.replaceChildren();
    if (!r.ok) return out.replaceChildren(h('p', { class: 'hint', text: tm(r.error) }));
    const rows = r.results.filter((x) => x.n > 0);
    const best = rows.reduce((m, x) => (m === null || x.wer < m ? x.wer : m), null);
    const secs = (ms) => `${(ms / 1000).toFixed(1)} s`;
    const notes = [];
    if (r.failure) notes.push(t('Stopped early: {why}', { why: tm(r.failure) }));
    else if (r.stopped) notes.push(t('Stopped before the end, so these numbers use fewer dictations.'));
    if (!rows.length) notes.push(t('Nothing could be measured.'));
    const details = (r.details || []).map((d) =>
      h(
        'div',
        { class: 'card lab-entry' },
        h('div', { class: 'meta' }, h('span', { class: 'mono', text: `${fmtDay(d.ts)} ${fmtClock(d.ts)}` }), d.app ? h('span', { text: d.app }) : null),
        h('div', { class: 'lab-line' }, h('h3', { text: t('Your correction') }), h('div', { class: 'diff', text: d.reference })),
        ...d.outputs.map((o) =>
          h(
            'div',
            { class: 'lab-line' },
            h('h3', {}, t(LAB_ENGINES[o.engine][0]), o.wer != null ? h('span', { class: 'mono', text: ` ${pct(o.wer)}` }) : null),
            o.text == null ? h('p', { class: 'hint', text: t('No result for this one.') }) : diffView(d.reference, o.text)
          )
        )
      )
    );
    out.replaceChildren(
      ...(rows.length
        ? [
            h(
              'table',
              { class: 'lab-table' },
              h('thead', {}, h('tr', {}, ...[t('Engine'), t('Words wrong'), t('Typical time'), t('Requests'), t('Dictations')].map((x) => h('th', { text: x })))),
              h(
                'tbody',
                {},
                ...r.results.map((x) =>
                  h(
                    'tr',
                    { class: x.n > 0 && x.wer === best ? 'best' : '' },
                    h('td', {}, h('strong', { text: t(LAB_ENGINES[x.engine][0]) }), h('div', { class: 'hint', text: t(LAB_ENGINES[x.engine][1]) })),
                    h('td', { text: x.n ? pct(x.wer) : '-' }),
                    h('td', { text: x.n ? secs(x.medianMs) : '-' }),
                    h('td', { text: String(x.calls) }),
                    h('td', { text: String(x.n) })
                  )
                )
              )
            ),
            h('p', { class: 'hint', text: t('"Words wrong" is how far each engine is from the text you corrected yourself, so lower is better. Case and punctuation are not counted. Switch engine in Settings > Dictation if another one suits your voice better.') }),
          ]
        : []),
      ...notes.map((x) => h('p', { class: 'hint', text: x })),
      ...(details.length ? [h('h2', { class: 'gap-top', text: t('Each dictation') }), h('p', { class: 'hint', text: t(DIFF_KEY) }), ...details] : [])
    );
  };

  const paint = () => {
    if (!plan || !plan.ok) return body.replaceChildren(h('p', { class: 'hint', text: plan ? t('Not available right now.') : t('Checking…') }));
    if (!plan.enough) {
      const why = plan.keepAudio !== 'all' ? ' ' + t('Recordings are only kept for corrected dictations when “Keep recordings” is set to All.') : '';
      return body.replaceChildren(
        h('p', { class: 'hint', text: t('Compares the ways Vocalis can write your words, using dictations you corrected in History. You have {n} with a recording; the test needs {min}.', { n: plan.entries, min: plan.min }) + why }),
        out
      );
    }
    const agree = h('input', { type: 'checkbox', disabled: labRun.running });
    const goBtn = h('button', { class: 'btn primary', type: 'button', text: t('Test on my history'), disabled: true });
    const stop = h('button', { class: 'btn', type: 'button', text: t('Stop'), hidden: !labRun.running });
    const prog = h('span', { class: 'hint', text: labRun.progress });
    labProgressSink = (p) => {
      labRun.progress = t('{done} of {total} dictations done', { done: p.done, total: p.total });
      prog.textContent = labRun.progress;
    };
    agree.onchange = () => (goBtn.disabled = !agree.checked || labRun.running);
    const usd = plan.usd < 0.01 ? t('under 1 cent') : t('about ${usd}', { usd: plan.usd.toFixed(2) });
    goBtn.onclick = async () => {
      labRun.running = true;
      labRun.result = null;
      goBtn.disabled = true;
      agree.disabled = true;
      stop.hidden = false;
      out.replaceChildren();
      labRun.progress = t('Starting...');
      prog.textContent = labRun.progress;
      let r;
      try {
        r = await api.labRun(agree.checked);
      } catch {
        r = { ok: false, error: t('The test could not run.') };
      }
      labRun.running = false;
      labRun.progress = '';
      labRun.result = r;
      // The page may have been left and drawn again meanwhile.
      if (current === 'lab') render(true);
    };
    stop.onclick = () => {
      stop.disabled = true;
      labRun.progress = t('Stopping after the current request...');
      prog.textContent = labRun.progress;
      api.labStop();
    };
    body.replaceChildren(
      h('p', { class: 'hint', text: t('Runs {n} corrected dictations from History (up to 20, newest first) through each way of writing your words, and shows which one gets closest to your corrections.', { n: plan.entries }) }),
      h('label', { class: 'check' }, agree, t('Send {n} recordings to Gemini again: about {calls} requests, {usd} on a paid plan (nothing on a free key).', { n: plan.entries, calls: plan.calls, usd })),
      h('div', { class: 'btn-line' }, goBtn, stop, prog),
      out,
      h('p', { class: 'hint gap-top', text: t('The recordings go to your AI provider for this test, like when you dictate. The results, with your words, show only on this page while Vocalis is open: nothing is logged or saved.') })
    );
    paintResults(labRun.result);
  };
  paint();
  api.labPlan().then(
    (p) => {
      plan = p;
      if (current === 'lab') paint();
    },
    () => {
      plan = { ok: false };
      paint();
    }
  );
  return [
    h('button', { class: 'link back', type: 'button', onclick: () => go('settings') }, ic('arrow-left', 14), h('span', { text: t('Settings') })),
    pageHead(t('Quality Lab'), t('How close each way of writing comes to the corrections you made in History.')),
    body,
  ];
}

function diagnosticsSection() {
  const body = h('div', { class: 'card rows' });
  const times = h('div', { class: 'card rows gap-top' });
  const button = h('button', { class: 'btn', type: 'button', text: t('Run checks') });
  const paintTimes = (r) => {
    const list = r ? r.timings : [];
    times.replaceChildren(
      ...(list.length
        ? [
            setRow(t('Median wait'), t('From the end of your speech to the text appearing.'), h('span', { class: 'mono', text: `${r.medianWaitMs} ms` })),
            ...list.map((x) =>
              h(
                'div',
                { class: 'set diag-time' },
                h('span', { class: 'mono', text: new Date(x.at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' }) }),
                h('span', { class: 'hint', text: t('spoke {rec} ms · typed after {wait} ms · {engine}', { rec: x.recordedMs, wait: x.waitMs, engine: x.engine }) })
              )
            ),
          ]
        : [h('div', { class: 'empty' }, h('strong', { text: t('No dictations yet') }), t('Timings of your last 20 dictations appear here. They hold numbers only, never your words, and are forgotten when Vocalis closes.'))])
    );
  };
  const paint = (r) => {
    body.replaceChildren(
      ...DIAG_ROWS.map(([id, title, idle]) => {
        const c = r && r[id];
        return setRow(t(title), c ? tm(c.detail) : t(idle), c ? h('span', { class: `diag-state ${c.state}`, text: DIAG_STATE[c.state] ? t(DIAG_STATE[c.state]) : c.state }) : h('span', { class: 'hint', text: '—' }));
      }),
      ...(r && r.live
        ? [
            setRow(
              t('Live connection'),
              r.live.sessions
                ? t('{drops} of {n} live dictations lost the connection. Vocalis then wrote them from the recording.', { drops: r.live.drops, n: r.live.sessions })
                : t('Counted when you dictate with live text. Numbers only.'),
              h('span', { class: 'mono', text: r.live.sessions ? `${r.live.drops} / ${r.live.sessions}` : '—' })
            ),
          ]
        : [])
    );
    paintTimes(r);
  };
  const run = async () => {
    button.disabled = true;
    button.textContent = t('Checking…');
    try {
      paint(await api.diagnostics(true));
    } catch {
      note(t('The checks could not run'));
    }
    button.disabled = false;
    button.textContent = t('Run checks');
  };
  button.onclick = run;
  paint(null);
  api.diagnostics(false).then(paint, () => {});
  const saveReport = h('button', { class: 'btn ghost', type: 'button', text: t('Save report') });
  saveReport.onclick = async () => {
    saveReport.disabled = true;
    saveReport.textContent = t('Checking');
    try {
      const r = await api.diagnosticsSave();
      if (r.ok) note(t('Report saved. Attach it to your bug report.'));
      else if (!r.cancelled) note(tm(r.error || 'The file could not be saved.'));
    } catch (e) {
      note(t('The file could not be saved.'));
    }
    saveReport.disabled = false;
    saveReport.textContent = t('Save report');
  };
  return h(
    'section',
    { class: 'section' },
    h('div', { class: 'section-head' }, h('h2', { text: t('Diagnostics') }), saveReport, button),
    body,
    h('p', { class: 'hint gap-top', text: t('The checks ask Gemini for its list of models, the same request Settings makes. Nothing else leaves this PC.') }),
    h('p', { class: 'hint gap-top', text: t('Save report runs the checks and saves them with the timings, your PC and your settings to a file you attach to a bug report yourself. It never holds dictated text, keys, word lists, snippets, Modes, app names or window titles.') }),
    times
  );
}

// ---------- backup and restore ----------
const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;

function backupRows() {
  const panel = h('div', { class: 'backup-panel', hidden: true });
  const close = () => {
    panel.hidden = true;
    panel.replaceChildren();
    api.backupCancel();
  };
  const field = (placeholder) => h('input', { class: 'input', type: 'password', placeholder, autocomplete: 'off', spellcheck: 'false' });
  const check = (label, checked, disabled) => {
    const box = h('input', { type: 'checkbox', checked: checked || null, disabled: disabled || null });
    box.checked = !!checked;
    return [box, h('label', { class: 'check' }, box, label)];
  };

  const openBackup = () => {
    const pw = field(t('Password (8 or more characters)'));
    const again = field(t('Type it again'));
    const [hist, histLabel] = check(t('Include my history (the text only, never recordings)'), false);
    const msg = h('p', { class: 'hint', role: 'status' });
    const save = h('button', { class: 'btn primary', type: 'button', text: t('Save backup…') });
    save.onclick = async () => {
      if (pw.value.length < 8) return void (msg.textContent = t('Use a password of at least 8 characters.'));
      if (pw.value !== again.value) return void (msg.textContent = t('The two passwords are different.'));
      save.disabled = true;
      msg.textContent = t('Saving…');
      try {
        const r = await api.backupSave(pw.value, hist.checked);
        msg.textContent = r.ok ? t('Saved to {path}', { path: r.path }) : r.cancelled ? '' : tm(r.error);
        if (r.ok) pw.value = again.value = '';
      } catch (e) {
        msg.textContent = String(e);
      }
      save.disabled = false;
    };
    panel.replaceChildren(
      h('p', { class: 'hint', text: t('Saves your settings, dictionary, snippets and corrections in one file protected by this password. Your API key is never in it. If you forget the password, nobody can open the file.') }),
      pw,
      again,
      histLabel,
      h('div', { class: 'btn-line' }, save, h('button', { class: 'btn', type: 'button', text: t('Close'), onclick: close })),
      msg
    );
    panel.hidden = false;
    pw.focus();
  };

  const openRestore = () => {
    const msg = h('p', { class: 'hint', role: 'status' });
    const choose = h('button', { class: 'btn primary', type: 'button', text: t('Choose backup file…') });
    const cancel = h('button', { class: 'btn', type: 'button', text: t('Close'), onclick: close });
    const body = h('div', { class: 'backup-step' });
    const showPlan = (p) => {
      const rows = [
        ['settings', plural(p.settings, t('setting would change'), t('settings would change')), p.settings > 0],
        ['dictionary', plural(p.dictionaryNew, t('new word'), t('new words')), p.dictionaryNew > 0],
        ['snippets', plural(p.snippetsNew, t('new snippet'), t('new snippets')) + (p.snippetsKept ? '; ' + t('{n} phrases you already have are kept as they are', { n: p.snippetsKept }) : ''), p.snippetsNew > 0],
        ['corrections', plural(p.correctionsNew, t('new correction'), t('new corrections')) + (p.correctionsKept ? '; ' + t('{n} you already have are kept', { n: p.correctionsKept }) : ''), p.correctionsNew > 0],
      ];
      if (p.hasHistory) rows.push(['history', p.historyOff ? t('History is off in Settings, so it will not be restored') : plural(p.historyNew, t('dictation you do not have yet'), t('dictations you do not have yet')), p.historyNew > 0 && !p.historyOff]);
      const boxes = {};
      const lines = rows.map(([key, text, on]) => {
        const [box, label] = check(text, on, !on);
        boxes[key] = box;
        return label;
      });
      const go = h('button', { class: 'btn primary', type: 'button', text: t('Restore the ticked items') });
      go.onclick = async () => {
        const choices = Object.fromEntries(Object.keys(boxes).map((k) => [k, boxes[k].checked]));
        go.disabled = true;
        const r = await api.backupRestore(choices);
        if (!r.ok) {
          msg.textContent = tm(r.error);
          go.disabled = false;
          return;
        }
        await refreshState(true);
        note(t('Backup restored'));
      };
      const made = p.createdAt ? new Date(p.createdAt).toLocaleDateString(dateLocale()) : '';
      body.replaceChildren(h('p', { class: 'hint', text: (made ? t('Made on {date} by Vocalis {v}.', { date: made, v: p.app || '' }) : t('Made by Vocalis {v}.', { v: p.app || '' })) + ' ' + t('Nothing changes until you press the button, and what you already have is never overwritten.') }), ...lines, go);
    };
    choose.onclick = async () => {
      const r = await api.backupChoose();
      if (!r.ok) {
        msg.textContent = r.cancelled ? '' : tm(r.error);
        return;
      }
      msg.textContent = '';
      const pw = field(t('Backup password'));
      const open = h('button', { class: 'btn primary', type: 'button', text: t('Open') });
      const submit = async () => {
        open.disabled = true;
        msg.textContent = t('Opening…');
        const x = await api.backupInspect(pw.value);
        open.disabled = false;
        if (!x.ok) return void (msg.textContent = tm(x.error));
        msg.textContent = '';
        showPlan(x.plan);
      };
      open.onclick = submit;
      pw.onkeydown = (e) => e.key === 'Enter' && submit();
      body.replaceChildren(h('p', { class: 'hint', text: r.name }), pw, open);
      pw.focus();
    };
    panel.replaceChildren(h('p', { class: 'hint', text: t('Choose a file made by Back up. You will see what it holds before anything changes.') }), body, h('div', { class: 'btn-line' }, choose, cancel), msg);
    panel.hidden = false;
  };

  return [
    setRow(
      t('Back up and restore'),
      t('Keep your settings, dictionary, snippets and corrections in a password-protected file, for a new PC or a fresh install.'),
      h('div', { class: 'btn-line' }, h('button', { class: 'btn', type: 'button', text: t('Back up…'), onclick: openBackup }), h('button', { class: 'btn', type: 'button', text: t('Restore…'), onclick: openRestore }))
    ),
    panel,
  ];
}

// ---------- sync between PCs ----------
let syncSink = null;

function syncRows() {
  const status = h('div', { class: 'row-sub', role: 'status' });
  const ctl = h('div', { class: 'btn-line' });
  const panel = h('div', { class: 'backup-panel', hidden: true });
  const msg = h('p', { class: 'hint', role: 'status' });
  const btn = (text, onclick) => h('button', { class: 'btn', type: 'button', text, onclick });
  const field = (placeholder) => h('input', { class: 'input', type: 'password', placeholder, autocomplete: 'off', spellcheck: 'false' });
  const closePanel = () => {
    panel.hidden = true;
    panel.replaceChildren();
    msg.textContent = '';
  };
  const show = (st) => {
    if (!st?.on) {
      status.textContent = t('Keeps your dictionary, snippets and corrections the same on your PCs, through a folder that OneDrive, Google Drive or Dropbox already syncs. Encrypted with your password. Never your API key, History or recordings.');
      ctl.replaceChildren(btn(t('Start sync…'), () => openPanel(false)), btn(t('Join from another PC…'), () => openPanel(true)));
      return;
    }
    const when = st.lastOk ? new Date(st.lastOk).toLocaleString(dateLocale(), { dateStyle: 'medium', timeStyle: 'short' }) : '';
    status.textContent = st.busy
      ? t('Syncing…')
      : st.error
        ? tm(st.error)
        : t('Synced {when} with {name} in {folder}.', { when, name: st.name || '', folder: st.folder || '' }) + (st.conflicts ? ' ' + t('{n} entries were changed on both PCs; the version on this PC was kept.', { n: st.conflicts }) : '');
    ctl.replaceChildren(
      btn(t('Sync now'), async () => {
        await api.syncNow();
        status.textContent = t('Syncing…');
      }),
      btn(t('Stop sync'), async () => {
        if (!(await ask({ title: t('Stop sync on this PC?'), text: t('Your lists stay as they are here. The sync file stays in the cloud folder for your other PCs.'), ok: t('Stop sync') }))) return;
        show(await api.syncStop());
      })
    );
  };
  const openPanel = (existing) => {
    const pw = field(existing ? t('Sync password') : t('Password (8 or more characters)'));
    const again = existing ? null : field(t('Type it again'));
    const go = h('button', { class: 'btn primary', type: 'button', text: existing ? t('Choose the sync file…') : t('Save the sync file…') });
    go.onclick = async () => {
      if (pw.value.length < 8) return void (msg.textContent = t('Use a password of at least 8 characters.'));
      if (again && pw.value !== again.value) return void (msg.textContent = t('The two passwords are different.'));
      go.disabled = true;
      msg.textContent = t('Syncing…');
      try {
        const r = await api.syncStart(pw.value, existing);
        if (r.ok) {
          closePanel();
          show(r.status);
          note(t('Sync is on'));
        } else msg.textContent = r.cancelled ? '' : tm(r.error);
      } catch (e) {
        msg.textContent = String(e);
      }
      go.disabled = false;
    };
    pw.onkeydown = (e) => e.key === 'Enter' && go.click();
    panel.replaceChildren(
      h('p', {
        class: 'hint',
        text: existing
          ? t('Choose the sync file your other PC saved and type its password. Nothing is lost: each PC keeps what it has and gets what the other has.')
          : t('Save the file in a folder that OneDrive, Google Drive or Dropbox syncs. On your other PC, use Join from another PC with the same password. If you forget the password, nobody can open the file.'),
      }),
      pw,
      again,
      h('div', { class: 'btn-line' }, go, btn(t('Close'), closePanel)),
      msg
    );
    panel.hidden = false;
    pw.focus();
  };
  syncSink = show;
  api.syncStatus().then(show).catch(() => {});
  return [h('div', { class: 'set' }, h('div', {}, h('div', { class: 'row-title', text: t('Sync between your PCs') }), status), h('div', { class: 'ctl' }, ctl)), panel];
}

// ---------- about ----------
const REPO = 'https://github.com/vocalis-labs/vocalis';
// all-contributors types (https://allcontributors.org/docs/en/emoji-key).
const CONTRIBUTION_NAMES = {
  a11y: tl('Accessibility'),
  bug: tl('Bug reports'),
  code: tl('Code'),
  content: tl('Content'),
  design: tl('Design'),
  doc: tl('Docs'),
  ideas: tl('Ideas'),
  infra: tl('Infrastructure'),
  maintenance: tl('Maintenance'),
  platform: tl('Packaging'),
  projectManagement: tl('Project management'),
  question: tl('Answering questions'),
  review: tl('Reviews'),
  security: tl('Security'),
  test: tl('Tests'),
  translation: tl('Translation'),
  userTesting: tl('User testing'),
};

function initials(name) {
  const parts = name.trim().split(/\s+/);
  return ((parts[0]?.[0] || '') + (parts.length > 1 ? parts[parts.length - 1][0] : '')).toUpperCase();
}

/** A profile picture, or initials while there is none. */
function avatar(p, size) {
  const box = h('span', { class: `avatar s${size}`, 'aria-hidden': 'true' });
  if (p.avatar) box.append(h('img', { src: p.avatar, alt: '', width: String(size), height: String(size), draggable: 'false' }));
  else box.textContent = initials(p.name || p.login);
  return box;
}

const profileUrl = (p) => `https://github.com/${p.login}`;
const roleText = (p) => (p.contributions || []).map((k) => (CONTRIBUTION_NAMES[k] ? t(CONTRIBUTION_NAMES[k]) : k)).join(', ');

/** Creator and contributors, loaded live from GitHub when About opens. */
function peopleSections() {
  const creatorBox = h('div', { class: 'card rows' }, h('div', { class: 'set person' }, h('span', { class: 'avatar s56 skeleton' }), h('div', { class: 'hint', text: t('Loading from GitHub…') }), h('div')));
  const heading = h('h2', { text: t('Contributors') });
  const grid = h('div', { class: 'faces' }, ...Array.from({ length: 3 }, () => h('span', { class: 'avatar s44 skeleton' })));
  const status = h('p', { class: 'hint faces-note' });

  api.aboutPeople().then((r) => {
    if (!creatorBox.isConnected) return;
    const c = r.creator;
    const face = h('button', { class: 'face', type: 'button', title: t('{name} on GitHub', { name: c.name }), 'aria-label': t('{name} on GitHub', { name: c.name }), onclick: () => api.openExternal(profileUrl(c)) }, avatar(c, 56));
    creatorBox.replaceChildren(
      h(
        'div',
        { class: 'set person' },
        face,
        h('div', {}, h('div', { class: 'row-title', text: c.name }), h('div', { class: 'row-sub', text: `@${c.login} · ${t('Created Vocalis')}` })),
        h('div', { class: 'ctl' }, h('button', { class: 'btn', type: 'button', onclick: () => api.openExternal(profileUrl(c)) }, t('GitHub profile'), ic('arrow-up-right', 14)))
      )
    );
    const people = r.contributors || [];
    heading.textContent = t('Contributors ({n})', { n: people.length });
    grid.replaceChildren(
      ...people.map((p) => {
        const roles = roleText(p);
        const label = `${p.name} (@${p.login})${roles ? ` · ${roles}` : ''}`;
        return h('button', { class: 'face', type: 'button', title: label, 'aria-label': t('{name} on GitHub', { name: p.name }), onclick: () => api.openExternal(profileUrl(p)) }, avatar(p, 44));
      })
    );
    status.textContent = r.live ? t('Live from GitHub. Select a picture to open that profile.') : t('GitHub could not be reached, so this is the list built into this version.');
  }).catch(() => {
    if (!creatorBox.isConnected) return;
    creatorBox.replaceChildren(h('div', { class: 'set' }, h('div', { class: 'hint', text: t('The creator and contributors could not be loaded. Open About again to retry.') })));
    grid.replaceChildren();
  });

  return [
    h('section', { class: 'section' }, h('div', { class: 'section-head' }, h('h2', { text: t('Creator') })), creatorBox),
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, heading),
      h(
        'div',
        { class: 'card rows' },
        h('div', { class: 'faces-wrap' }, grid, status),
        setRow(
          t('Help build Vocalis'),
          t('Code, translations, bug reports and ideas all count. Everyone who helps appears here.'),
          h('button', { class: 'btn', type: 'button', onclick: () => api.openExternal(`${REPO}/blob/main/CONTRIBUTING.md`) }, t('How to contribute'), ic('arrow-up-right', 14))
        )
      )
    ),
  ];
}

function about() {
  const out = [pageHead(t('About'), t('Real-time voice typing for Windows, powered by your own Gemini API key.'))];

  const logo = document.querySelector('.brand .logo').cloneNode(true);
  logo.setAttribute('width', '48');
  logo.setAttribute('height', '48');
  out.push(h('div', { class: 'card about-hero' }, logo, h('div', { class: 'about-name' }, h('h2', { text: 'Vocalis' }), h('p', { class: 'hint', text: t('Version {v}', { v: S.version }) }))));

  // Check for a new version any time, without waiting for the next automatic check.
  const updateCtl = h('div', { class: 'update-ctl' });
  updateBox = updateCtl;
  paintUpdate();
  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Updates') })),
      h(
        'div',
        { class: 'card rows' },
        setRow(
          t('Check for updates'),
          S.settings.autoUpdate ? t('Vocalis also checks by itself every few hours and installs new versions when you are not dictating.') : t('Automatic updates are off in Settings, so new versions install only when you choose.'),
          updateCtl,
          true
        )
      )
    )
  );

  out.push(...peopleSections());

  const link = (title, sub, url) =>
    setRow(title, sub, h('button', { class: 'btn', type: 'button', onclick: () => api.openExternal(url) }, t('Open'), ic('arrow-up-right', 14)));
  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Links') })),
      h(
        'div',
        { class: 'card rows' },
        link(t('What’s new'), t('Release notes for version {v}.', { v: S.version }), `${REPO}/releases/tag/v${S.version}`),
        link(t('Report a problem or suggest an idea'), t('Opens the issue forms on GitHub.'), `${REPO}/issues/new/choose`),
        link(t('Source code'), t('Vocalis is open source. Read the code, follow changes or help out.'), REPO),
        link(t('Security'), t('How to report a security problem privately.'), `${REPO}/security/policy`)
      )
    )
  );

  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('Privacy') })),
      h(
        'div',
        { class: 'card rows' },
        setRow(t('Where your words go'), providerName() ? t('Audio and text go straight from this PC to Google’s Gemini API with your API key, and text to {provider} with your key for it, and nowhere else. Vocalis has no server, no account and no analytics.', { provider: providerName() }) : t('Audio and text go straight from this PC to Google’s Gemini API with your API key, and nowhere else. Vocalis has no server, no account and no analytics.'), null),
        setRow(t('Where your data is kept'), t('Keys, settings, history and recordings stay on this PC, encrypted for your Windows account.'), h('button', { class: 'btn', type: 'button', text: t('Open folder'), title: S.dataDir || '', onclick: () => api.openDataFolder() })),
        setRow('GitHub', t('Vocalis asks GitHub for the newest version every few hours, and for the contributor list when you open About. Nothing about you is sent.'), null)
      )
    )
  );

  out.push(
    h(
      'section',
      { class: 'section' },
      h('div', { class: 'section-head' }, h('h2', { text: t('License and credits') })),
      h(
        'div',
        { class: 'card rows' },
        link(t('MIT License'), t('Free to use, change and share.'), `${REPO}/blob/main/LICENSE`),
        setRow(t('Built with'), t('Google Gemini for speech and cleanup, Tauri and Rust for the app, Lucide icons (ISC), Instrument Sans, Noto Sans Bengali and Geist Mono fonts (SIL Open Font License).'), null)
      )
    )
  );
  out.push(h('p', { class: 'hint footnote', text: t('© 2026 Vocalis Labs and contributors.') }));
  return out;
}

let updateBox = null;
// Paints the box even before its page is on screen: pages are built first and
// shown afterwards, so waiting for isConnected left the row empty until the
// first automatic check.
function paintUpdate() {
  if (!updateBox) return;
  const u = (S && S.update) || { state: 'idle' };
  const v = u.version;
  const text =
    {
      idle: t('Checks for updates a minute after Vocalis starts.'),
      checking: t('Checking for updates…'),
      upToDate: t('You have the newest version.'),
      available: u.portable ? t('Version {v} is out. The portable version cannot update itself.', { v }) : t('Version {v} is ready to install.', { v }),
      downloading: t('Downloading version {v}…', { v }),
      ready: t('Version {v} installs as soon as you stop dictating.', { v }),
      failed: t('Could not check for updates: {why}', { why: tm(u.message) || t('unknown error') }),
      off: t('Development builds do not update.'),
    }[u.state] || '';
  let btn = null;
  if (u.state === 'available') {
    btn = h('button', { class: 'btn primary', type: 'button', text: u.portable ? t('Download') : t('Install now'), onclick: () => api.installUpdate() });
  } else if (u.state !== 'off') {
    const working = u.state === 'checking' || u.state === 'downloading' || u.state === 'ready';
    btn = h('button', { class: 'btn', type: 'button', text: t('Check for updates'), disabled: working, onclick: () => api.checkUpdate() });
  }
  updateBox.replaceChildren(h('span', { class: 'hint', role: 'status', text }), btn);
}
let desc;

// ---------- boot ----------
async function refreshState(quiet = false) {
  S = await api.state();
  renderChrome();
  render(quiet);
}

api.onEvent(async (ev) => {
  if (ev.type === 'status') {
    S.status = ev.data;
    renderChrome();
  } else if (ev.type === 'history') {
    const fresh = await api.state();
    S.stats = fresh.stats;
    S.failedCount = fresh.failedCount;
    renderChrome();
    refreshList();
  } else if (ev.type === 'settings') {
    S.settings = ev.data;
    renderChrome();
    // Lists changed by sync: redraw them, unless the person is typing.
    if (['dictionary', 'snippets', 'memory'].includes(current) && !document.querySelector('#view :focus')) render(true);
  } else if (ev.type === 'sync') {
    syncSink?.(ev.data);
  } else if (ev.type === 'incognito') {
    S.incognito = !!ev.data;
    renderChrome();
  } else if (ev.type === 'miclevel') {
    micLevelSink?.(ev.data);
  } else if (ev.type === 'labprogress') {
    labProgressSink?.(ev.data);
  } else if (ev.type === 'navigate') {
    go(ev.data);
  } else if (ev.type === 'localprogress') {
    localProgressSink?.(ev.data);
  } else if (ev.type === 'fileprogress') {
    fileProgressSink?.(ev.data);
  } else if (ev.type === 'filedrag') {
    fileDragSink?.(ev.data && current === 'files');
  } else if (ev.type === 'filepicked') {
    fileNote = ev.data.ok ? '' : tm(ev.data.error);
    if (current !== 'files') go('files');
    else fileReload?.();
  } else if (ev.type === 'update') {
    S.update = ev.data;
    paintUpdate();
  }
});

I18N.load().then(() => refreshState());

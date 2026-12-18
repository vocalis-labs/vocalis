'use strict';
// First run: API key, languages, then the person reads three short, easy
// paragraphs aloud. Vocalis checks the microphone and the language, shows the
// words it heard differently and remembers the fixes the person accepts.

const api = window.vocalis;
const root = document.getElementById('root');

const PASSAGES = [
  {
    id: 'bn',
    title: tl('Read this in Bangla'),
    titleBn: 'বাংলায় পড়ুন',
    lang: 'bn',
    text: 'আজ আকাশ নীল, রোদ খুব ভালো। আমি সকালে চা খাই, তারপর কাজে যাই। বিকালে আমি একটু বই পড়ি। রাতে আমরা সবাই একসাথে ভাত খাই। কাল আমি বাজারে যাব।',
  },
  {
    id: 'en',
    title: tl('Read this in English'),
    titleBn: 'ইংরেজিতে পড়ুন',
    lang: 'en',
    text: 'Today the sky is blue and the sun is warm. I drink tea in the morning, then I go to work. In the evening I read a book. At night we all eat dinner together. Tomorrow I will go to the market.',
  },
  {
    id: 'mix',
    title: tl('Now mix them, as you talk every day'),
    titleBn: 'এবার মিশিয়ে বলুন, যেভাবে রোজ কথা বলেন',
    lang: 'bn',
    text: 'আমি আজ office এ যাব। Meeting টা দশটায়, তাই আমি একটু আগে বের হব। ফিরে এসে তোমাকে message দেব।',
  },
];

const LANGS = [
  ['bn-BD', 'Bangla', 'বাংলা'],
  ['en-US', 'English', 'English'],
  ['hi-IN', 'Hindi', 'हिन्दी'],
  ['ur-PK', 'Urdu', 'اردو'],
];

let S = null;
let step = 0;
const results = {}; // passage id -> { heard, pairs, score }
let fixes = []; // [{ from, to, keep }]
let currentMeter = null;
let currentLive = null;
api.onLive((text) => {
  if (currentLive) currentLive(text);
});
api.onLevel((rms) => {
  if (!currentMeter || !currentMeter.isConnected) return;
  const v = Math.min(1, Math.pow(rms * 6, 0.7));
  currentMeter.firstChild.style.width = Math.round(v * 100) + '%';
});

// ---------- tiny DOM helper ----------
function h(tag, props = {}, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (k === 'text') el.textContent = v;
    else if (k === 'html') el.innerHTML = v;
    else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'class') el.className = v;
    else if (v !== false && v != null) el.setAttribute(k, v === true ? '' : v);
  }
  for (const c of kids.flat()) if (c != null && c !== false) el.append(c);
  return el;
}
const icon = (name, size = 16) => h('span', { class: 'i', html: window.icon(name, size), 'aria-hidden': 'true' });

// ---------- word comparison ----------
// The check is about hearing, not spelling. These count as the same word:
//  - the same sound in another script ("office" / "অফিস", "Meeting" / "মিটিং"),
//  - one word written as two ("দশটায়" / "দশ টায়") or two as one,
//  - accepted spelling variants that sound alike ("বিকালে" / "বিকেলে").
function tokens(text) {
  return (text.normalize('NFC').match(/[\p{L}\p{N}][\p{L}\p{N}\p{M}'’‌‍-]*/gu) || []).map((w) => ({ raw: w, key: w.toLowerCase().replace(/[‌‍'’-]/g, '') }));
}

// Bangla letters and vowel signs to Latin sounds (quoted: some are combining signs).
const BN = new Map([
  ['অ', 'o'], ['আ', 'a'], ['ই', 'i'], ['ঈ', 'i'], ['উ', 'u'], ['ঊ', 'u'], ['ঋ', 'ri'], ['এ', 'e'], ['ঐ', 'oi'], ['ও', 'o'],
  ['ঔ', 'ou'], ['া', 'a'], ['ি', 'i'], ['ী', 'i'], ['ু', 'u'], ['ূ', 'u'], ['ৃ', 'ri'], ['ে', 'e'], ['ৈ', 'oi'], ['ো', 'o'],
  ['ৌ', 'ou'], ['ক', 'k'], ['খ', 'k'], ['গ', 'g'], ['ঘ', 'g'], ['ঙ', 'ng'], ['চ', 'c'], ['ছ', 'c'], ['জ', 'j'], ['ঝ', 'j'],
  ['ঞ', 'n'], ['ট', 't'], ['ঠ', 't'], ['ড', 'd'], ['ঢ', 'd'], ['ণ', 'n'], ['ত', 't'], ['থ', 't'], ['দ', 'd'], ['ধ', 'd'],
  ['ন', 'n'], ['প', 'p'], ['ফ', 'f'], ['ব', 'b'], ['ভ', 'b'], ['ম', 'm'], ['য', 'j'], ['র', 'r'], ['ল', 'l'], ['শ', 's'],
  ['ষ', 's'], ['স', 's'], ['হ', 'h'], ['ড়', 'r'], ['ঢ়', 'r'], ['য়', 'y'], ['ৎ', 't'], ['ং', 'ng'], ['ঃ', 'h'], ['ঁ', ''],
  ['্', ''],
]);
const BN_DIGITS = '০১২৩৪৫৬৭৮৯';

/** A rough sound spelling in Latin letters, the same for Bangla and English. */
function sound(word) {
  let w = word.normalize('NFD').normalize('NFC').toLowerCase();
  if (/[ঀ-৿]/.test(w)) {
    w = Array.from(w)
      .map((ch) => (BN.get(ch) ?? (BN_DIGITS.includes(ch) ? String(BN_DIGITS.indexOf(ch)) : /[a-z0-9]/.test(ch) ? ch : '')))
      .join('');
  } else {
    w = w
      .normalize('NFD')
      .replace(/\p{M}/gu, '')
      .replace(/[^a-z0-9]/g, '')
      .replace(/ph/g, 'f')
      .replace(/ck/g, 'k')
      .replace(/c(?=[eiy])/g, 's')
      .replace(/g(?=e$|es$|ed$)/g, 'j')
      .replace(/(ee|ea|ie)/g, 'i')
      .replace(/oo/g, 'u')
      .replace(/q/g, 'k')
      .replace(/x/g, 'ks')
      .replace(/c/g, 'k')
      .replace(/w/g, 'o')
      .replace(/(?<=.)e$/, '')
      .replace(/y$/, 'i');
  }
  return w.replace(/(.)\1+/g, '$1');
}
const consonants = (s) => s.replace(/[aeiouy]/g, '');

function editDistance(a, b) {
  const d = Array.from({ length: b.length + 1 }, (_, j) => j);
  for (let i = 1; i <= a.length; i++) {
    let prev = d[0];
    d[0] = i;
    for (let j = 1; j <= b.length; j++) {
      const t = d[j];
      d[j] = Math.min(d[j] + 1, d[j - 1] + 1, prev + (a[i - 1] === b[j - 1] ? 0 : 1));
      prev = t;
    }
  }
  return d[b.length];
}

/** 2 = same word, 1 = same sound written another way (another script or spelling), 0 = different. */
function sameWord(exp, got) {
  if (exp === got) return 2;
  const a = sound(exp);
  const b = sound(got);
  if (!a || !b) return 0;
  if (a === b) return 1;
  const ca = consonants(a);
  const cb = consonants(b);
  if (ca.length >= 2 && ca === cb) return 1;
  const longest = Math.max(a.length, b.length);
  return longest >= 4 && 1 - editDistance(a, b) / longest >= 0.75 ? 1 : 0;
}
const otherScript = (a, b) => /[ঀ-৿]/.test(a) !== /[ঀ-৿]/.test(b);

/**
 * Aligns heard words to expected words, allowing one word heard as two and two
 * as one. Returns, per expected word, whether it was heard and what was heard.
 */
function compare(expected, heard) {
  const a = tokens(expected);
  const b = tokens(heard);
  const n = a.length;
  const m = b.length;
  const best = Array.from({ length: n + 2 }, () => new Float64Array(m + 2));
  const move = Array.from({ length: n + 1 }, () => new Array(m + 1));
  for (let i = n; i >= 0; i--) {
    for (let j = m; j >= 0; j--) {
      if (i === n && j === m) continue;
      let v = -1;
      let how = null;
      const tryMove = (score, step) => {
        if (score > v) {
          v = score;
          how = step;
        }
      };
      if (i < n) tryMove(best[i + 1][j], ['skipE']);
      if (j < m) tryMove(best[i][j + 1], ['skipH']);
      if (i < n && j < m) {
        const s = sameWord(a[i].key, b[j].key);
        tryMove(best[i + 1][j + 1] + (s ? 1 : 0.01), [s ? 'match' : 'sub', 1, 1, s]);
        if (j + 1 < m) {
          const s2 = sameWord(a[i].key, b[j].key + b[j + 1].key);
          if (s2) tryMove(best[i + 1][j + 2] + 0.999, ['match', 1, 2, s2]);
        }
        if (i + 1 < n) {
          const s3 = sameWord(a[i].key + a[i + 1].key, b[j].key);
          if (s3) tryMove(best[i + 2][j + 1] + 1.999, ['match', 2, 1, s3]);
        }
      }
      best[i][j] = v;
      move[i][j] = how;
    }
  }
  const ok = new Array(n).fill(false);
  const heardAt = new Array(n).fill('');
  const pairs = [];
  let lastHeard = -1;
  for (let i = 0, j = 0; i < n || j < m; ) {
    const [kind, di, dj, s] = move[i][j];
    if (kind === 'skipE') i++;
    else if (kind === 'skipH') j++;
    else {
      const exp = a.slice(i, i + di).map((t) => t.raw).join(' ');
      const got = b.slice(j, j + dj).map((t) => t.raw).join(' ');
      for (let k = i; k < i + di; k++) {
        ok[k] = kind === 'match';
        if (kind === 'match') lastHeard = k;
      }
      if (kind === 'sub') {
        heardAt[i] = got;
        pairs.push({ from: got, to: exp, keep: true });
      } else if (s === 1 && di === 1 && dj === 1 && otherScript(exp, got)) {
        // Heard right, written in the other script: offer it, unticked.
        pairs.push({ from: got, to: exp, keep: false, script: true });
      }
      i += di;
      j += dj;
    }
  }
  return { ok, heardAt, words: a, pairs, lastHeard, score: n ? ok.filter(Boolean).length / n : 0 };
}

// ---------- screens ----------
const TOTAL = 2 + PASSAGES.length + 1;

function frame(...content) {
  const bars = h('div', { class: 'steps', 'aria-hidden': 'true' }, ...Array.from({ length: TOTAL }, (_, k) => h('span', { class: k <= step ? 'on' : '' })));
  root.replaceChildren(bars, ...content.filter((c) => c != null && c !== false));
}

function render() {
  if (step === 0) return welcome();
  if (step === 1) return languages();
  if (step < 2 + PASSAGES.length) return reading(PASSAGES[step - 2]);
  return finish();
}

function next() {
  step++;
  render();
}

function welcome() {
  const keyInput = h('input', { class: 'input', type: 'password', placeholder: t('Paste your Gemini API key'), autocomplete: 'off', spellcheck: 'false', 'aria-label': t('Gemini API key') });
  // Back from AI Studio: a Gemini key copied there fills the box by itself.
  let watching = false;
  window.onfocus = async () => {
    if (!watching || keyInput.value) return;
    const key = await api.keyOnClipboard('gemini').catch(() => null);
    if (!key || keyInput.value) return;
    watching = false;
    keyInput.value = key;
    keyInput.focus();
    note.className = 'note';
    note.textContent = t('Key pasted from the clipboard. Press Save key to check it.');
  };
  const note = h('p', { class: 'note' });
  const go = h('button', { class: 'btn primary', type: 'button' }, h('span', { text: S.hasKey ? t('Start') : t('Save key and start') }), icon('arrow-right'));
  go.onclick = async () => {
    if (!S.hasKey) {
      go.disabled = true;
      note.className = 'note';
      note.textContent = t('Checking the key…');
      const r = await api.setKey(keyInput.value);
      go.disabled = false;
      if (!r.ok) {
        note.className = 'note err';
        note.textContent = tm(r.error) || t('That key did not work');
        return;
      }
      S.hasKey = true;
    }
    next();
  };
  keyInput.onkeydown = (e) => e.key === 'Enter' && go.click();
  frame(
    h('div', {}, h('h1', { text: t('Welcome to Vocalis') }), h('p', { class: 'lead', text: t('Speak in any app and Vocalis types it for you. This takes about two minutes: pick your languages, then read three short paragraphs aloud so Vocalis can check how it hears you.') }), I18N.lang === 'bn' ? null : h('p', { class: 'lead bn', text: 'যেকোনো অ্যাপে কথা বলুন, Vocalis লিখে দেবে। দুই মিনিট লাগবে: ভাষা বেছে নিন, তারপর তিনটি ছোট অনুচ্ছেদ জোরে পড়ুন।' })),
    S.hasKey
      ? null
      : h(
          'div',
          { class: 'card' },
          h('p', { class: 'note', text: t('Vocalis uses your own Gemini API key. It is free to create and stays encrypted on this PC.') }),
          h('div', { class: 'row', style: 'margin-top:12px' }, keyInput),
          h('div', { class: 'row', style: 'margin-top:10px' }, h('button', { class: 'link', type: 'button', text: t('Get a free key in Google AI Studio'), onclick: () => ((watching = true), api.openExternal('https://aistudio.google.com/apikey')) }), h('span', { class: 'spacer' })),
          note
        ),
    h('div', { class: 'foot' }, h('button', { class: 'link', type: 'button', text: t('Skip setup'), onclick: () => api.finish() }), h('span', { class: 'spacer' }), go)
  );
  if (!S.hasKey) keyInput.focus();
}

function languages() {
  const chosen = new Set(S.languages.length ? S.languages : ['bn-BD', 'en-US']);
  const list = h(
    'div',
    { class: 'choices' },
    LANGS.map(([code, en, nat]) => {
      const box = h('input', { type: 'checkbox', checked: chosen.has(code) || null });
      box.onchange = () => (box.checked ? chosen.add(code) : chosen.delete(code));
      return h('label', { class: 'choice' }, box, h('span', { text: en }), h('span', { class: 'native', text: nat }));
    })
  );
  frame(
    h('div', {}, h('h1', { text: t('Which languages do you speak?') }), h('p', { class: 'lead', text: t('Vocalis still understands every language, but knowing yours stops it from mixing up languages that sound alike, such as Bangla and Hindi. You can add more in Settings.') }), h('p', { class: 'lead bn', text: 'আপনি কোন ভাষায় কথা বলেন? এতে বাংলা আর হিন্দি গুলিয়ে যাবে না।' })),
    list,
    h(
      'div',
      { class: 'foot' },
      h('button', { class: 'link', type: 'button', text: t('Back'), onclick: () => ((step = 0), render()) }),
      h('span', { class: 'spacer' }),
      h(
        'button',
        {
          class: 'btn primary',
          type: 'button',
          onclick: async () => {
            S.languages = LANGS.map((l) => l[0]).filter((c) => chosen.has(c)).concat(S.languages.filter((c) => !LANGS.some((l) => l[0] === c)));
            await api.saveSettings({ languages: S.languages });
            next();
          },
        },
        h('span', { text: t('Continue') }),
        icon('arrow-right')
      )
    )
  );
}

function reading(p) {
  const para = h('p', { class: 'read' + (p.lang === 'bn' ? ' bn' : ''), lang: p.lang });
  // While reading: words light up as Vocalis hears them.
  const showLive = (text) => {
    const cmp = compare(p.text, text);
    para.replaceChildren();
    let rest = p.text;
    cmp.words.forEach((w, k) => {
      const at = rest.indexOf(w.raw);
      if (at > 0) para.append(rest.slice(0, at));
      para.append(h('span', { class: 'w' + (k <= cmp.lastHeard ? (cmp.ok[k] ? ' lit' : ' skip') : ''), text: w.raw }));
      rest = rest.slice(at + w.raw.length);
    });
    para.append(rest);
  };
  const showText = (cmp) => {
    para.replaceChildren();
    if (!cmp) {
      para.textContent = p.text;
      return;
    }
    // Rebuild the paragraph with the words that were heard differently marked.
    let rest = p.text;
    cmp.words.forEach((w, k) => {
      const at = rest.indexOf(w.raw);
      if (at > 0) para.append(rest.slice(0, at));
      para.append(h('span', { class: 'w' + (cmp.ok[k] ? '' : ' miss'), text: w.raw }));
      if (!cmp.ok[k] && cmp.heardAt[k]) para.append(h('span', { class: 'heard', text: cmp.heardAt[k] }));
      rest = rest.slice(at + w.raw.length);
    });
    para.append(rest);
  };
  showText(results[p.id]?.cmp);

  const meter = h('div', { class: 'meter', hidden: true }, h('i'));
  const note = h('p', { class: 'note' });
  const main = h('button', { class: 'btn primary', type: 'button' });
  const again = h('button', { class: 'btn', type: 'button', hidden: true }, icon('rotate-ccw'), h('span', { text: t('Start over') }));
  const nextBtn = h('button', { class: 'btn' + (results[p.id] ? ' primary' : ''), type: 'button' }, h('span', { text: step - 1 === PASSAGES.length ? t('See results') : t('Next') }), icon('arrow-right'));
  let recording = false;

  const idle = () => {
    recording = false;
    currentLive = null;
    para.classList.remove('live');
    meter.hidden = true;
    again.hidden = true;
    main.className = 'btn' + (results[p.id] ? '' : ' primary');
    main.disabled = false;
    main.replaceChildren(icon('mic'), h('span', { text: results[p.id] ? t('Read again') : t('Start reading') }));
  };
  const start = async () => {
    note.className = 'note';
    note.textContent = '';
    const r = await api.startReading();
    if (!r.ok) {
      note.className = 'note err';
      note.textContent = tm(r.error);
      return;
    }
    recording = true;
    currentLive = showLive;
    para.classList.add('live');
    meter.hidden = false;
    again.hidden = false;
    main.className = 'btn rec';
    main.replaceChildren(icon('check'), h('span', { text: t('I finished reading') }));
    note.textContent = t('Read at your normal speed. Pauses are fine.');
  };
  const stop = async () => {
    recording = false;
    currentLive = null;
    para.classList.remove('live');
    main.disabled = true;
    again.hidden = true;
    meter.hidden = true;
    main.replaceChildren(h('span', { text: t('Checking…') }));
    const r = await api.stopReading(p.text);
    idle();
    if (!r.ok) {
      showText(results[p.id]?.cmp);
      note.className = 'note err';
      note.textContent = tm(r.error);
      return;
    }
    const cmp = compare(p.text, r.heard);
    results[p.id] = { heard: r.heard, cmp, language: r.language };
    showText(cmp);
    const right = cmp.ok.filter(Boolean).length;
    note.className = 'note ' + (cmp.score >= 0.9 ? 'ok' : '');
    note.replaceChildren(
      h('span', { class: 'score', text: t('{right} of {total} words right.', { right, total: cmp.words.length }) + ' ' }),
      cmp.score >= 0.9 ? t('Vocalis hears you well.') : cmp.score >= 0.6 ? t('Underlined words were heard differently; you can teach Vocalis the fix at the end.') : t('Much was missed. Check the microphone in Settings, move closer and read again.')
    );
    nextBtn.className = 'btn primary';
    main.className = 'btn';
  };
  main.onclick = () => (recording ? stop() : start());
  again.onclick = async () => {
    await api.cancelReading();
    idle();
    showText(null);
    start();
  };
  nextBtn.onclick = async () => {
    if (recording) await api.cancelReading();
    next();
  };
  currentMeter = meter;
  idle();
  frame(
    h('div', {}, h('h1', { text: t(p.title) }), I18N.lang === 'bn' ? null : h('p', { class: 'lead bn', text: p.titleBn })),
    h('div', { class: 'card' }, para),
    h('div', { class: 'row' }, main, again, meter),
    note,
    h(
      'div',
      { class: 'foot' },
      h('button', { class: 'link', type: 'button', text: t('Back'), onclick: async () => (recording && (await api.cancelReading()), (step -= 1), render()) }),
      h('span', { class: 'spacer' }),
      nextBtn
    )
  );
}

function finish() {
  const seen = new Set();
  fixes = [];
  for (const p of PASSAGES) {
    for (const pair of results[p.id]?.cmp.pairs || []) {
      const k = pair.from.toLowerCase();
      if (seen.has(k)) continue;
      seen.add(k);
      fixes.push({ ...pair });
    }
  }
  const done = PASSAGES.filter((p) => results[p.id]);
  const avg = done.length ? done.reduce((s, p) => s + results[p.id].cmp.score, 0) / done.length : 0;
  const list = fixes.length
    ? h(
        'ul',
        { class: 'fixes' },
        fixes.map((f) => {
          const box = h('input', { type: 'checkbox', checked: f.keep });
          box.onchange = () => (f.keep = box.checked);
          return h(
            'li',
            {},
            h('label', {}, box, h('span', { class: 'from', text: f.from }), icon('arrow-right', 14), h('span', { text: f.to }), f.script ? h('span', { class: 'hint', text: t('always write it this way') }) : null)
          );
        })
      )
    : null;
  const keys = (S.hotkey || 'Ctrl + Win').split(' + ').map((k) => h('kbd', { text: k }));
  const keysWithPlus = keys.flatMap((k, i) => (i ? [' + ', k] : [k]));
  const finishBtn = h('button', { class: 'btn primary', type: 'button' }, h('span', { text: t('Start using Vocalis') }), icon('check'));
  finishBtn.onclick = async () => {
    finishBtn.disabled = true;
    const keep = fixes.filter((f) => f.keep).map(({ from, to }) => ({ from, to }));
    if (keep.length) await api.learn(keep);
    await api.finish();
  };
  frame(
    h(
      'div',
      {},
      h('h1', { text: done.length ? t('Vocalis heard {pct}% of your words right', { pct: Math.round(avg * 100) }) : t('You are ready') }),
      h('p', { class: 'lead', text: fixes.length ? t('Ticked fixes are remembered: Vocalis writes them the right way from now on. Words it heard right but wrote in the other script are listed unticked; tick them if you want that spelling every time.') : done.length ? t('Nothing to fix. Vocalis hears you well.') : t('You can run the voice check any time from Settings.') })
    ),
    list ? h('div', { class: 'card' }, list) : null,
    h('div', { class: 'card keys' }, h('p', { class: 'note', style: 'color:var(--text)' }, t('Put your cursor anywhere, hold'), ' ', ...keysWithPlus, ' ', t('and speak. Let go and the text appears. Double-tap to keep talking hands-free; press Esc or the ✕ on the pill to cancel.'))),
    h('div', { class: 'foot' }, h('button', { class: 'link', type: 'button', text: t('Back'), onclick: () => ((step -= 1), render()) }), h('span', { class: 'spacer' }), finishBtn)
  );
}

I18N.load()
  .then(() => api.state())
  .then((s) => {
    S = s;
    render();
  });

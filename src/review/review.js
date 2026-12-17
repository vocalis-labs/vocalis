'use strict';
// Ask first: the text of a dictation, shown before it goes in. Put it in
// (changed or not), copy it, or drop it. History keeps it either way.
// The same window is the Ask card: a spoken question, Gemini's answer and
// its sources, to read aloud, copy or type.
(() => {
  const api = window.vocalis;
  const root = document.getElementById('root');
  let view = null;

  const h = (tag, props, ...kids) => {
    const el = document.createElement(tag);
    for (const [k, v] of Object.entries(props || {})) {
      if (v == null || v === false) continue;
      if (k === 'class') el.className = v;
      else if (k === 'text') el.textContent = v;
      else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
      else el.setAttribute(k, v === true ? '' : v);
    }
    for (const kid of kids.flat()) if (kid != null && kid !== false) el.append(kid);
    return el;
  };

  let box = null;
  const answer = async (action) => {
    if (!view) return;
    const v = view;
    if (v.kind === 'ask' && action !== 'discard' && !v.answer) return;
    view = null;
    stopVoice();
    for (const b of root.querySelectorAll('button')) b.disabled = true;
    await api.answer(v.id, action, v.kind === 'ask' ? v.answer : box ? box.value : '');
  };

  // Read aloud: Gemini speech as 16-bit mono PCM, played with Web Audio.
  let voice = null;
  let voiceBtn = null;
  function stopVoice() {
    if (voice) {
      try {
        voice.src.stop();
      } catch {}
      voice.ctx.close();
      voice = null;
    }
    if (voiceBtn) voiceBtn.textContent = t('Read aloud');
  }
  async function readAloud(text, btn, errEl) {
    if (voice) return stopVoice();
    btn.disabled = true;
    btn.textContent = t('Getting the voice');
    const r = await api.speak(text).catch((e) => ({ ok: false, error: String(e) }));
    btn.disabled = false;
    btn.textContent = t('Read aloud');
    if (!r.ok) {
      errEl.textContent = tm(r.error);
      return;
    }
    const bytes = Uint8Array.from(atob(r.pcm), (c) => c.charCodeAt(0));
    const n = bytes.length >> 1;
    const dv = new DataView(bytes.buffer);
    const ctx = new AudioContext();
    const buf = ctx.createBuffer(1, n, r.rate);
    const ch = buf.getChannelData(0);
    for (let i = 0; i < n; i++) ch[i] = dv.getInt16(i * 2, true) / 32768;
    const src = ctx.createBufferSource();
    src.buffer = buf;
    src.connect(ctx.destination);
    src.onended = () => voice && voice.src === src && stopVoice();
    voice = { ctx, src };
    src.start();
    btn.textContent = t('Stop');
  }

  function showAsk(v) {
    const where = [v.mode, v.app].filter(Boolean).join(' · ');
    const err = h('p', { class: 'why err', role: 'alert' });
    const body = v.loading
      ? h('div', { class: 'said ask-wait', text: t('Looking it up') })
      : v.error
        ? h('div', { class: 'said', text: tm(v.error) })
        : h('div', { class: 'said', tabindex: '0', text: v.answer });
    const sources = (v.sources || []).length
      ? h('div', { class: 'ask-sources' }, h('span', { text: t('Sources') }), ...v.sources.map((s) => h('button', { class: 'link', type: 'button', text: s.title, title: s.url, onclick: () => api.openLink(s.url) })))
      : null;
    const ready = !!v.answer;
    voiceBtn = h('button', { class: 'btn', type: 'button', text: t('Read aloud'), disabled: !ready, onclick: () => readAloud(v.answer, voiceBtn, err) });
    const close = h('button', { class: 'btn', type: 'button', text: t('Close'), title: 'Esc', onclick: () => answer('discard') });
    const copy = h('button', { class: 'btn', type: 'button', text: t('Copy'), disabled: !ready, onclick: () => answer('copy') });
    const type = h('button', { class: 'btn primary', type: 'button', text: t('Type it'), title: 'Ctrl+Enter', disabled: !ready, onclick: () => answer('insert') });
    // replaceChildren would show a null as the text "null": leave it out.
    root.replaceChildren(
      ...[
        h('div', { class: 'head' }, h('h1', { text: t('Ask') }), where ? h('span', { class: 'app', text: where }) : null),
        h('p', { class: 'ask-q', text: v.question }),
        body,
        sources,
        v.answer && v.searched === false ? h('p', { class: 'why', text: t('Answered without Google Search, which your keys can’t use right now, so it may be out of date.') }) : null,
        err,
        h('div', { class: 'row' }, close, voiceBtn, copy, type),
      ].filter(Boolean),
    );
    (ready ? type : close).focus();
  }

  function show(v) {
    if (!v || typeof v.id !== 'number') return;
    if (view && view.id !== v.id) stopVoice();
    view = v;
    if (v.kind === 'ask') return showAsk(v);
    const where = [v.mode, v.app].filter(Boolean).join(' · ');
    box = h('textarea', { 'aria-label': t('Text'), spellcheck: 'true' });
    box.value = v.text || '';
    const drop = h('button', { class: 'btn', type: 'button', text: t('Drop'), title: t('Put nothing in (Esc). History keeps it.'), onclick: () => answer('discard') });
    const copy = h('button', { class: 'btn', type: 'button', text: t('Copy'), title: t('Put it on the clipboard instead'), onclick: () => answer('copy') });
    const go = h('button', { class: 'btn primary', type: 'button', text: v.sends ? t('Send') : t('Put in'), title: 'Ctrl+Enter', onclick: () => answer('insert') });
    const note = h('p', { class: 'why', text: v.sends ? t('Ctrl+Enter puts it in and presses Enter. Esc drops it.') : t('Ctrl+Enter puts it in. Esc drops it.') });
    root.replaceChildren(
      h('div', { class: 'head' }, h('h1', { text: t('Check before it goes in') }), where ? h('span', { class: 'app', text: where }) : null),
      box,
      note,
      h('div', { class: 'row' }, drop, copy, go),
    );
    box.focus();
    box.setSelectionRange(box.value.length, box.value.length);
  }

  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      answer('discard');
    } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      answer('insert');
    }
  });
  if (api) {
    I18N.load().then(() => {
      api.onOpen(show);
      api.state().then((v) => v && show(v));
    });
  }
})();

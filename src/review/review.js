'use strict';
// Ask first: the text of a dictation, shown before it goes in. Put it in
// (changed or not), copy it, or drop it. History keeps it either way.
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
    view = null;
    for (const b of root.querySelectorAll('button')) b.disabled = true;
    await api.answer(v.id, action, box ? box.value : '');
  };

  function show(v) {
    if (!v || typeof v.id !== 'number') return;
    view = v;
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

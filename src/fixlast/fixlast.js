'use strict';
// Fix last: what Vocalis just typed, with Undo, the raw words, and Edit.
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

  const run = async (action, text) => {
    for (const b of root.querySelectorAll('button')) b.disabled = true;
    await api.apply(action, text);
  };

  function show(v) {
    view = v;
    if (!v) return;
    const head = h('div', { class: 'head' }, h('h1', { text: t('Fix last') }), v.app ? h('span', { class: 'app', text: v.app }) : null);
    const said = h('p', { class: 'said', text: v.text });
    const why = v.canReplace ? null : h('p', { class: 'why', text: tm(v.why) });
    const undo = h('button', { class: 'btn', type: 'button', text: t('Undo'), onclick: () => run('undo') });
    const raw = h('button', { class: 'btn', type: 'button', text: t('As heard'), title: t('Put back the words as they were heard, before tidying'), onclick: () => run('raw') });
    const edit = h('button', { class: 'btn primary', type: 'button', text: t('Edit…'), onclick: () => editing(v) });
    const report = v.app ? h('button', { class: 'link', type: 'button', text: t('Doesn’t work in this app?'), title: t('Opens a GitHub issue with the app’s name and your Vocalis version. Nothing you said is in it.'), onclick: () => api.report() }) : null;
    undo.disabled = !v.canReplace;
    raw.disabled = !v.canReplace || !v.raw;
    // replaceChildren turns null into the text "null", so leave it out.
    root.replaceChildren(...[head, said, why, h('div', { class: 'row' }, report, h('span', { class: 'grow' }), undo, raw, edit)].filter(Boolean));
    edit.focus();
  }

  function editing(v) {
    const box = h('textarea', { 'aria-label': t('Text'), spellcheck: 'true' });
    box.value = v.text;
    const go = h('button', { class: 'btn primary', type: 'button', text: v.canReplace ? t('Replace') : t('Save fix'), onclick: () => run('edit', box.value) });
    const back = h('button', { class: 'btn', type: 'button', text: t('Back'), onclick: () => show(v) });
    const note = h('p', { class: 'why', text: v.canReplace ? t('The text in the app is replaced, and Vocalis learns from your changes.') : t('{why} The fix is saved in History and learned.', { why: tm(v.why) }) });
    root.replaceChildren(h('div', { class: 'head' }, h('h1', { text: t('Edit') })), box, note, h('div', { class: 'row' }, back, go));
    box.focus();
    box.setSelectionRange(box.value.length, box.value.length);
    box.addEventListener('keydown', (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') go.click();
    });
  }

  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') api.close();
  });
  if (api) {
    I18N.load().then(() => {
      api.onOpen(show);
      api.state().then((v) => v && show(v));
    });
  }
})();

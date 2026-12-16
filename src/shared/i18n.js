'use strict';
// The interface in the language chosen in Settings. Text is written in
// English and looked up in that language's file (src/shared/lang/<code>.json);
// text without a translation stays in English. Call `await I18N.load()`
// before the page first draws. Then `t(text)` gives the text in that
// language, and `t(text, { name })` also fills in each {name}.
(() => {
  let table = {};
  const fill = (s, vars) => (vars ? s.replace(/\{(\w+)\}/g, (m, k) => (k in vars ? String(vars[k]) : m)) : s);
  // Marks text in a list built when the script loads, before the language
  // is known; translate it with t() where it is drawn.
  window.tl = (text) => text;
  window.t = (text, vars) => fill(Object.prototype.hasOwnProperty.call(table, text) ? table[text] : text, vars);
  window.I18N = {
    lang: 'en',
    async load() {
      try {
        const r = await window.__TAURI__.core.invoke('ui_strings');
        table = (r && r.strings) || {};
        this.lang = (r && r.lang) || 'en';
      } catch {
        table = {};
        this.lang = 'en';
      }
      document.documentElement.lang = this.lang;
      // Text written in the page's HTML: its title, tooltips and labels.
      document.title = window.t(document.title);
      for (const el of document.querySelectorAll('[title], [aria-label]')) {
        for (const a of ['title', 'aria-label']) {
          if (el.hasAttribute(a)) el.setAttribute(a, window.t(el.getAttribute(a)));
        }
      }
    },
  };
})();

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
  // Messages from the app itself (errors, the pill's notices) arrive as
  // English text, sometimes with a value in them. tm() finds the text in the
  // table, or a text with {placeholders} that matches it, or else translates
  // it sentence by sentence. Anything it doesn't know stays in English.
  let patterns = null;
  const esc = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  function compile() {
    patterns = [];
    for (const key of Object.keys(table)) {
      const parts = key.split(/(\{\w+\})/);
      if (parts.length < 2 || !parts.some((p, i) => i % 2 === 0 && p.trim())) continue;
      const names = [];
      const src = parts.map((p, i) => (i % 2 ? (names.push(p.slice(1, -1)), '([\\s\\S]*?)') : esc(p))).join('');
      patterns.push({ re: new RegExp('^' + src + '$'), names, key });
    }
    patterns.sort((a, b) => b.key.length - a.key.length);
  }
  function one(msg, depth) {
    if (Object.prototype.hasOwnProperty.call(table, msg)) return table[msg];
    if (!patterns) compile();
    for (const p of patterns) {
      const m = p.re.exec(msg);
      if (!m) continue;
      const vars = {};
      p.names.forEach((n, i) => {
        const v = m[i + 1];
        // A value that is itself a sentence (the reason in "Stopped early: …").
        vars[n] = depth < 2 && /\s/.test(v.trim()) ? v.match(/^\s*/)[0] + window.tm(v.trim(), depth + 1) : v;
      });
      return fill(table[p.key], vars);
    }
    return null;
  }
  window.tm = (msg, depth = 0) => {
    if (typeof msg !== 'string' || !msg.trim()) return msg;
    const whole = one(msg, depth);
    if (whole != null) return whole;
    const parts = msg.split(/(?<=[.!?])\s+/);
    return parts.length > 1 ? parts.map((p) => one(p, depth) ?? p).join(' ') : msg;
  };
  window.I18N = {
    lang: 'en',
    async load() {
      try {
        const r = await window.__TAURI__.core.invoke('ui_strings');
        table = (r && r.strings) || {};
        patterns = null;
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

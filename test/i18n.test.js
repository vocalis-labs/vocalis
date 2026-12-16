'use strict';
// Every interface text the code marks for translation is in each language
// file, and every text in a language file is still used somewhere.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');
const path = require('path');

const root = path.join(__dirname, '..');
const langDir = path.join(root, 'src', 'shared', 'lang');

function files(dir, exts) {
  const out = [];
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) out.push(...files(p, exts));
    else if (exts.includes(path.extname(e.name))) out.push(p);
  }
  return out;
}

const unquote = (s, q) =>
  s.replace(new RegExp('\\\\' + q, 'g'), q).replace(/\\n/g, '\n').replace(/\\\\/g, '\\');

// Texts the code asks for: t('…') and tl('…') in pages, tr(lang, "…") and t("…") in Rust,
// and the title, tooltips and labels written in the pages' HTML.
function usedTexts() {
  const used = new Set();
  for (const f of files(path.join(root, 'src'), ['.js'])) {
    const src = fs.readFileSync(f, 'utf8');
    for (const m of src.matchAll(/\b(?:t|tl)\(\s*'((?:[^'\\]|\\.)*)'/g)) used.add(unquote(m[1], "'"));
  }
  for (const f of files(path.join(root, 'src'), ['.html'])) {
    const src = fs.readFileSync(f, 'utf8');
    if (!src.includes('i18n.js')) continue;
    for (const m of src.matchAll(/<title>([^<]*)<\/title>/g)) used.add(m[1]);
    for (const m of src.matchAll(/\b(?:title|aria-label)="([^"]*)"/g)) used.add(m[1]);
  }
  for (const f of files(path.join(root, 'src-tauri', 'src'), ['.rs'])) {
    const src = fs.readFileSync(f, 'utf8');
    if (!src.includes('i18n::')) continue;
    for (const m of src.matchAll(/\btr(?:_with)?\(\s*[^,()]+,\s*"((?:[^"\\]|\\.)*)"/g)) used.add(unquote(m[1], '"'));
    for (const m of src.matchAll(/\bt\(\s*"((?:[^"\\]|\\.)*)"/g)) used.add(unquote(m[1], '"'));
  }
  return used;
}

const langs = fs.readdirSync(langDir).filter((f) => f.endsWith('.json'));

test('there is at least one language file', () => {
  assert.ok(langs.includes('bn.json'));
});

for (const file of langs) {
  const table = JSON.parse(fs.readFileSync(path.join(langDir, file), 'utf8'));
  const used = usedTexts();

  test(`${file} translates every text the interface asks for`, () => {
    const missing = [...used].filter((s) => !(s in table));
    assert.deepStrictEqual(missing, []);
  });

  test(`${file} has no texts the interface no longer uses`, () => {
    // The app's own messages are plain Rust strings, shown through tm().
    const rust = files(path.join(root, 'src-tauri', 'src'), ['.rs'])
      .filter((f) => !f.endsWith('_tests.rs'))
      .map((f) => fs.readFileSync(f, 'utf8'))
      .join('\n');
    const inRust = (s) => rust.includes(JSON.stringify(s)) || rust.includes(JSON.stringify(' ' + s));
    const unused = Object.keys(table).filter((s) => !used.has(s) && !inRust(s));
    assert.deepStrictEqual(unused, []);
  });
}

// The voice check compares what was read with what was heard. It must judge
// hearing, not spelling: the same word in another script, one word written as
// two, and spelling variants that sound alike all count as right.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');

const src = fs.readFileSync(path.join(__dirname, '../src/renderer/setup/setup.js'), 'utf8');
const compare = new Function(src.slice(src.indexOf('// ---------- word comparison ----------'), src.indexOf('// ---------- screens ----------')) + '; return compare;')();
const misses = (r) => r.words.filter((_, k) => !r.ok[k]).map((w) => w.raw);

test('English words heard in Bangla script and split words count as right', () => {
  const r = compare(
    'আমি আজ office এ যাব। Meeting টা দশটায়, তাই আমি একটু আগে বের হব। ফিরে এসে তোমাকে message দেব।',
    'আমি আজ অফিস এ যাব। মিটিং টা দশ টায়, তাই আমি একটু আগে বের হব। ফিরে এসে তোমাকে মেসেজ দেব।'
  );
  assert.deepStrictEqual(misses(r), []);
  // Offered, unticked, so the user can choose English letters every time.
  assert.deepStrictEqual(
    r.pairs.map((p) => [p.from, p.to, p.keep]),
    [
      ['অফিস', 'office', false],
      ['মিটিং', 'Meeting', false],
      ['মেসেজ', 'message', false],
    ]
  );
});

test('spelling variants that sound alike count as right', () => {
  const r = compare('আজ আকাশ নীল, রোদ খুব ভালো। বিকালে আমি একটু বই পড়ি।', 'আজ আকাশ নীল, রোড খুব ভালো। বিকেলে আমি একটু বই পড়ি।');
  assert.deepStrictEqual(misses(r), []);
  assert.deepStrictEqual(r.pairs, []);
});

test('words really heard as something else are marked and offered ticked', () => {
  const r = compare('আমি সকালে চা খাই, তারপর কাজে যাই।', 'আমি বিকালে কফি খাই, তারপর বাড়ি যাই।');
  assert.deepStrictEqual(misses(r), ['সকালে', 'চা', 'কাজে']);
  assert.ok(r.pairs.every((p) => p.keep));
  const en = compare('I drink tea in the morning.', 'I drink coffee in the morning.');
  assert.deepStrictEqual(misses(en), ['tea']);
});

test('a partial transcript lights words up to the last one heard', () => {
  const r = compare('Today the sky is blue and the sun is warm.', 'Today the sky');
  assert.strictEqual(r.lastHeard, 2);
  assert.strictEqual(compare('Today the sky', '').lastHeard, -1);
});

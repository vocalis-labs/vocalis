// The commit-message rules from CONTRIBUTING.md.
const test = require('node:test');
const assert = require('node:assert');

const load = () => import('../scripts/check-commit.mjs');

const good = [
  'feat(streaming): type each word as soon as it is stable',
  'fix(input): paste in Notepad instead of typing',
  'docs: explain the release process',
  'feat(hotkeys)!: use Ctrl + Alt as the default dictation key',
  'chore(release): 1.2.0',
  'build(deps): bump tauri-plugin-autostart from 2.5.1 to 2.6.0 in /src-tauri',
  'ci(deps): bump actions/checkout from 7.0.1 to 7.1.0',
  'build(deps-dev): bump lucide-static from 1.89.0 to 1.92.0',
  'fix(input): paste in Notepad\n\nWindows 11 Notepad drops characters.\n\nCloses #12',
  'Merge branch \'main\' into feat/x',
  'Revert "feat(ui): add dark mode"',
  'fix(ui): keep focus\n# Please enter the commit message for your changes.\n',
];

const bad = [
  ['update', /type\(scope\): summary/],
  ['Fixed stuff.', /type\(scope\): summary/],
  ['feature: add x', /Unknown type "feature"/],
  ['fix(network): retry', /Unknown scope "network"/],
  ['feat: Add dark mode', /lowercase/],
  ['fix: paste in Notepad.', /full stop/],
  ['feat: added dark mode', /imperative/],
  ['fix: fix bug', /does not help/],
  ['fix(input): paste\nbody right away', /blank line/],
  [`feat: ${'x'.repeat(100)}`, /aim for 72/],
  ['fix: ', /type\(scope\): summary|empty/],
];

test('accepts messages that follow the rules', async () => {
  const { checkMessage } = await load();
  for (const m of good) assert.deepStrictEqual(checkMessage(m), [], m);
});

test('rejects messages that break them, with a reason', async () => {
  const { checkMessage } = await load();
  for (const [m, why] of bad) {
    const problems = checkMessage(m);
    assert.ok(problems.some((p) => why.test(p)), `${JSON.stringify(m)} -> ${JSON.stringify(problems)}`);
  }
});

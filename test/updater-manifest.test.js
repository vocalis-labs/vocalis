// latest.json, which installed copies read to update themselves.
const test = require('node:test');
const assert = require('node:assert');

const load = () => import('../scripts/updater-manifest.mjs');

test('points at the installer of the same release', async () => {
  const { manifest } = await load();
  const m = manifest('1.2.0', 'c2lnbmF0dXJl\n', new Date('2026-12-10T12:00:00.123Z'));
  assert.deepStrictEqual(m, {
    version: '1.2.0',
    notes: 'https://github.com/vocalis-labs/vocalis/releases/tag/v1.2.0',
    pub_date: '2026-12-10T12:00:00Z',
    platforms: {
      'windows-x86_64': {
        signature: 'c2lnbmF0dXJl',
        url: 'https://github.com/vocalis-labs/vocalis/releases/download/v1.2.0/Vocalis_1.2.0_x64-setup.exe',
      },
    },
  });
});

test('refuses a bad version or an empty signature', async () => {
  const { manifest } = await load();
  assert.throws(() => manifest('v1.2.0', 'x'), /not a version/);
  assert.throws(() => manifest('1.2', 'x'), /not a version/);
  assert.throws(() => manifest('1.2.0-beta.1', 'x'), /not a version/);
  assert.throws(() => manifest('1.2.0', '  \n'), /signature is empty/);
});

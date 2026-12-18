import { test } from 'node:test';
import assert from 'node:assert/strict';
import { installerHash, manifests } from '../scripts/winget-manifest.mjs';

const HASH = 'c947672be3a85d0c5af92b4a2ce5308ed39586c796842894651a183eda71167c';
const SUMS = `${HASH}  Vocalis_1.30.0_x64-setup.exe\n${'0'.repeat(64)}  Vocalis_1.30.0_x64_portable.zip\n`;

test('the installer hash comes from SHA256SUMS.txt', () => {
  assert.equal(installerHash(SUMS, '1.30.0'), HASH.toUpperCase());
  assert.throws(() => installerHash(SUMS, '1.31.0'));
});

test('the manifests point at the release installer', () => {
  const m = manifests('1.30.0', HASH.toUpperCase());
  assert.deepEqual(Object.keys(m).sort(), [
    'VocalisLabs.Vocalis.installer.yaml',
    'VocalisLabs.Vocalis.locale.en-US.yaml',
    'VocalisLabs.Vocalis.yaml',
  ]);
  const inst = m['VocalisLabs.Vocalis.installer.yaml'];
  assert.match(inst, /InstallerType: nullsoft/);
  assert.match(inst, /Scope: user/);
  assert.match(inst, /releases\/download\/v1\.30\.0\/Vocalis_1\.30\.0_x64-setup\.exe/);
  assert.match(inst, new RegExp(`InstallerSha256: ${HASH.toUpperCase()}`));
  for (const body of Object.values(m)) {
    assert.match(body, /PackageIdentifier: VocalisLabs\.Vocalis\nPackageVersion: 1\.30\.0\n/);
  }
});

test('bad input is refused', () => {
  assert.throws(() => manifests('1.30', HASH.toUpperCase()));
  assert.throws(() => manifests('1.30.0', 'abc'));
});

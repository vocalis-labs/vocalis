// Writes the three winget manifests for a release, for a pull request to
// microsoft/winget-pkgs (manifests/v/VocalisLabs/Vocalis/<version>/).
//   node scripts/winget-manifest.mjs <version> <SHA256SUMS.txt> <out dir>
// SHA256SUMS.txt is the file attached to the GitHub release.
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const REPO = 'https://github.com/vocalis-labs/vocalis';
const ID = 'VocalisLabs.Vocalis';
const SCHEMA = '1.10.0';

/** The installer's SHA-256 from SHA256SUMS.txt, in upper case as winget writes it. */
export function installerHash(sums, version) {
  const name = `Vocalis_${version}_x64-setup.exe`;
  for (const line of String(sums).split(/\r?\n/)) {
    const m = line.trim().match(/^([0-9a-fA-F]{64})\s+\*?(.+)$/);
    if (m && m[2] === name) return m[1].toUpperCase();
  }
  throw new Error(`${name} is not in SHA256SUMS.txt`);
}

const head = (type) =>
  `# yaml-language-server: $schema=https://aka.ms/winget-manifest.${type}.${SCHEMA}.schema.json\n`;

/** The manifests by file name. */
export function manifests(version, sha256) {
  if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error(`not a version: ${version}`);
  if (!/^[0-9A-F]{64}$/.test(sha256)) throw new Error('not a SHA-256');
  const top = `PackageIdentifier: ${ID}\nPackageVersion: ${version}\n`;
  const tail = `ManifestVersion: ${SCHEMA}\n`;
  return {
    [`${ID}.yaml`]: head('version') + top + 'DefaultLocale: en-US\nManifestType: version\n' + tail,
    [`${ID}.installer.yaml`]:
      head('installer') +
      top +
      'InstallerType: nullsoft\n' +
      'Scope: user\n' +
      'InstallModes:\n- interactive\n- silent\n' +
      'UpgradeBehavior: install\n' +
      'ProductCode: Vocalis\n' +
      'ReleaseDate: ' + new Date().toISOString().slice(0, 10) + '\n' +
      'Installers:\n' +
      '- Architecture: x64\n' +
      `  InstallerUrl: ${REPO}/releases/download/v${version}/Vocalis_${version}_x64-setup.exe\n` +
      `  InstallerSha256: ${sha256}\n` +
      'ManifestType: installer\n' +
      tail,
    [`${ID}.locale.en-US.yaml`]:
      head('defaultLocale') +
      top +
      'PackageLocale: en-US\n' +
      'Publisher: Vocalis Labs\n' +
      `PublisherUrl: ${REPO}\n` +
      `PublisherSupportUrl: ${REPO}/issues\n` +
      'PackageName: Vocalis\n' +
      `PackageUrl: ${REPO}\n` +
      'License: MIT\n' +
      `LicenseUrl: ${REPO}/blob/main/LICENSE\n` +
      'Copyright: Copyright (c) 2026 Vocalis Labs and contributors\n' +
      'ShortDescription: Voice typing for Windows in any app, in Bangla, English and many more languages.\n' +
      'Moniker: vocalis\n' +
      'Tags:\n- dictation\n- speech-to-text\n- voice-typing\n- bangla\n- accessibility\n' +
      `ReleaseNotesUrl: ${REPO}/releases/tag/v${version}\n` +
      'ManifestType: defaultLocale\n' +
      tail,
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [version, sumsFile, out] = process.argv.slice(2);
  if (!version || !sumsFile || !out) {
    console.error('usage: node scripts/winget-manifest.mjs <version> <SHA256SUMS.txt> <out dir>');
    process.exit(1);
  }
  const files = manifests(version, installerHash(readFileSync(sumsFile, 'utf8'), version));
  mkdirSync(out, { recursive: true });
  for (const [name, body] of Object.entries(files)) writeFileSync(join(out, name), body);
  console.log(`wrote ${Object.keys(files).length} manifests for ${version} to ${out}`);
}

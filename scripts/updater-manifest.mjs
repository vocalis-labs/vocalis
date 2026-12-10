// Writes latest.json, the file installed copies of Vocalis read to find an update.
//   node scripts/updater-manifest.mjs <version> <installer.exe.sig> <out.json>
// The .sig file is made by `tauri build` when the updater signing key is set.
// Every release carries its own latest.json: stable installs read the one on the
// release marked Latest, beta installs the one on the newest release.
import { readFileSync, writeFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const REPO = 'https://github.com/vocalis-labs/vocalis';

/** The manifest for one version, in the format of the Tauri updater. */
export function manifest(version, signature, date = new Date()) {
  if (!/^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/.test(version)) throw new Error(`not a version: ${version}`);
  const sig = String(signature).trim();
  if (!sig) throw new Error('the signature is empty');
  const tag = `v${version}`;
  return {
    version,
    notes: `${REPO}/releases/tag/${tag}`,
    pub_date: date.toISOString().replace(/\.\d{3}Z$/, 'Z'),
    platforms: {
      'windows-x86_64': {
        signature: sig,
        url: `${REPO}/releases/download/${tag}/Vocalis_${version}_x64-setup.exe`,
      },
    },
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [version, sigFile, out] = process.argv.slice(2);
  if (!version || !sigFile || !out) {
    console.error('usage: node scripts/updater-manifest.mjs <version> <installer.exe.sig> <out.json>');
    process.exit(1);
  }
  writeFileSync(out, JSON.stringify(manifest(version, readFileSync(sigFile, 'utf8')), null, 2) + '\n');
  console.log(`wrote ${out} for ${version}`);
}

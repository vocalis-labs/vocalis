// Writes the GitHub release notes for one version, from CHANGELOG.md.
//   node scripts/release-notes.mjs <version> <SHA256SUMS.txt> <out.md>
//   node scripts/release-notes.mjs --title <version>   prints the release title
// A version with a pre-release part (1.2.0-beta.1) gets the beta notice.
import { readFileSync, writeFileSync } from 'node:fs';

/** "Vocalis 1.1.0", or "Vocalis 1.1.1 Beta 1" for 1.1.1-beta.1 (like the app). */
export function releaseTitle(v) {
  const [base, pre] = v.split(/-(.*)/s);
  if (!pre) return `Vocalis ${base}`;
  const [kind, ...n] = pre.split('.');
  const name = kind.toLowerCase() === 'rc' ? 'RC' : kind[0].toUpperCase() + kind.slice(1).toLowerCase();
  return `Vocalis ${base} ${name}${n.length ? ' ' + n.join('.') : ''}`;
}

if (process.argv[2] === '--title') {
  console.log(releaseTitle(process.argv[3]));
  process.exit(0);
}

const [v, sumsFile, out] = process.argv.slice(2);
if (!v || !sumsFile || !out) {
  console.error('usage: node scripts/release-notes.mjs <version> <SHA256SUMS.txt> <out.md>');
  process.exit(1);
}

const text = readFileSync(new URL('../CHANGELOG.md', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const start = text.indexOf(`## [${v}]`);
if (start < 0) {
  console.error(`CHANGELOG.md has no section for ${v}`);
  process.exit(1);
}
const rest = text.slice(start).split('\n').slice(1).join('\n');
const end = rest.search(/^## \[|^\[[^\]]+\]: /m);
const changes = (end < 0 ? rest : rest.slice(0, end))
  .trim()
  .replace(/^### /gm, '#### ')
  // Release pages keep line breaks, so join the CHANGELOG's wrapped lines.
  .replace(/\n {2,}/g, ' ');
const sums = readFileSync(sumsFile, 'utf8').trim();
const beta = v.includes('-');
const fence = '```';

const notes = `${
  beta
    ? `> [!WARNING]
> **This is a beta.** It has the newest changes for testing before they reach a stable release, and it may have bugs. For everyday use, take the [latest stable release](https://github.com/vocalis-labs/vocalis/releases/latest). Installing a beta replaces your installed Vocalis and keeps your settings and history; to go back, install the stable version over it. Please report problems with the bug form and mention the beta version.

`
    : ''
}### Download

| File | For |
|---|---|
| **Vocalis_${v}_x64-setup.exe** | Most people. Installs for your user only, with no admin rights needed, and adds WebView2 if Windows lacks it. |
| **Vocalis_${v}_x64_portable.zip** | Running without installing. Unzip and run \`Vocalis.exe\`. Needs WebView2, which Windows 11 already has. |

Requirements: Windows 10 or 11 (64-bit), a microphone, and a free Gemini API key from [Google AI Studio](https://aistudio.google.com/apikey).

> **Windows SmartScreen** may say "Windows protected your PC", because the installer is not code-signed yet. Choose **More info → Run anyway**. You can check the file first, as shown below.

### What's new

${changes}

### Verify your download

Compare the SHA-256 of the file you downloaded with the list below (also in \`SHA256SUMS.txt\`):

${fence}powershell
Get-FileHash .\\Vocalis_${v}_x64-setup.exe -Algorithm SHA256
${fence}

${fence}
${sums}
${fence}

Full history: [CHANGELOG.md](https://github.com/vocalis-labs/vocalis/blob/v${v}/CHANGELOG.md)
`;
writeFileSync(out, notes);
console.log(`Release notes for ${v}${beta ? ' (beta)' : ''} written to ${out}`);

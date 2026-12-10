// Keeps the version the same everywhere it is written.
//   node scripts/set-version.mjs 1.2.0   set it in every file
//   node scripts/set-version.mjs --check fail if the files disagree (CI)
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const files = {
  'package.json': {
    get: (t) => JSON.parse(t).version,
    set: (t, v) => t.replace(/("version":\s*")[^"]+(")/, `$1${v}$2`),
  },
  'src-tauri/tauri.conf.json': {
    get: (t) => JSON.parse(t).version,
    set: (t, v) => t.replace(/("version":\s*")[^"]+(")/, `$1${v}$2`),
  },
  'src-tauri/Cargo.toml': {
    get: (t) => /\[package\][^[]*?\nversion\s*=\s*"([^"]+)"/.exec(t)?.[1],
    set: (t, v) => t.replace(/(\[package\][^[]*?\nversion\s*=\s*")[^"]+(")/, `$1${v}$2`),
  },
  // The README badge shows the latest stable version, so betas leave it alone.
  'README.md': {
    stableOnly: true,
    get: (t) => /badge\/stable-(\d+\.\d+\.\d+)-/.exec(t)?.[1],
    set: (t, v) =>
      t.replace(
        /\[!\[Stable [^\]]+\]\(https:\/\/img\.shields\.io\/badge\/stable-\d+\.\d+\.\d+-/,
        `[![Stable ${v}](https://img.shields.io/badge/stable-${v}-`,
      ),
  },
  'src-tauri/Cargo.lock': {
    get: (t) => /\[\[package\]\]\nname = "vocalis"\nversion = "([^"]+)"/.exec(t)?.[1],
    set: (t, v) => t.replace(/(\[\[package\]\]\nname = "vocalis"\nversion = ")[^"]+(")/, `$1${v}$2`),
  },
};

const read = (f) => readFileSync(join(root, f), 'utf8').replace(/\r\n/g, '\n');
const arg = process.argv[2];

if (!arg || arg === '--check') {
  const found = Object.entries(files).map(([f, x]) => [f, x.get(read(f)), x.stableOnly]);
  const pre = found.some(([, v, stableOnly]) => !stableOnly && v?.includes('-'));
  for (const [f, v, stableOnly] of found) {
    console.log(`${v ?? '(missing)'}  ${f}${stableOnly && pre ? '  (stable badge, not checked for a beta)' : ''}`);
  }
  const checked = found.filter(([, , stableOnly]) => !(stableOnly && pre));
  const versions = new Set(checked.map(([, v]) => v));
  if (versions.size !== 1 || versions.has(undefined)) {
    console.error('Versions differ. Run: node scripts/set-version.mjs <version>');
    process.exit(1);
  }
  process.exit(0);
}

if (!/^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/.test(arg)) {
  console.error(`"${arg}" is not a semantic version like 1.2.0`);
  process.exit(1);
}
for (const [f, x] of Object.entries(files)) {
  if (x.stableOnly && arg.includes('-')) {
    console.log(`(kept)  ${f}: shows the latest stable version`);
    continue;
  }
  const before = read(f);
  const after = x.set(before, arg);
  if (x.get(after) !== arg) {
    console.error(`Could not set the version in ${f}`);
    process.exit(1);
  }
  writeFileSync(join(root, f), after);
  console.log(`${arg}  ${f}`);
}
console.log('Now add a section for it to CHANGELOG.md, commit, and tag it: git tag v' + arg);

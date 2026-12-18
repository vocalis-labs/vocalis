// Checks a commit message or pull request title against the project's
// commit rules (Conventional Commits, see CONTRIBUTING.md).
//   node scripts/check-commit.mjs "fix(input): paste in Notepad"
//   node scripts/check-commit.mjs --file .git/COMMIT_EDITMSG   (git hook)
//   node scripts/check-commit.mjs --title "$PR_TITLE"         (CI)
import { readFileSync } from 'node:fs';

export const TYPES = ['feat', 'fix', 'perf', 'refactor', 'test', 'docs', 'build', 'ci', 'style', 'chore', 'revert'];
export const SCOPES = [
  'dictation', 'streaming', 'hotkeys', 'input', 'audio', 'live', 'gemini', 'prompts',
  'lang', 'memory', 'store', 'ui', 'setup', 'tray', 'installer', 'release', 'deps',
  // Dependabot's own scope for development dependencies.
  'deps-dev',
];
// Aim for 72; 100 is the hard limit (the commitlint default), which leaves
// room for Dependabot titles such as "build(deps): bump x from 1.0 to 2.0 in /src-tauri".
const MAX_SUMMARY = 100;

/** Returns a list of problems; empty means the message is fine. */
export function checkMessage(message) {
  // Comment lines and the scissors block that git adds to the editor are not part of the message.
  const text = message.replace(/\r\n/g, '\n').split(/^# -+ >8 -+$/m)[0];
  const lines = text.split('\n').filter((l) => !l.startsWith('#'));
  while (lines.length && !lines[0].trim()) lines.shift();
  const first = lines[0] ?? '';

  // Merges, reverts and fixups made by git itself are left alone.
  if (/^(Merge |Revert "|fixup! |squash! |amend! )/.test(first)) return [];

  const problems = [];
  const m = /^(?<type>[a-z]+)(?:\((?<scope>[^()]*)\))?(?<bang>!)?: (?<summary>.*)$/.exec(first);
  if (!m) {
    return [
      `The first line must look like "type(scope): summary", for example "fix(input): paste in Notepad". Got: "${first}"`,
    ];
  }
  const { type, scope, summary } = m.groups;
  if (!TYPES.includes(type)) problems.push(`Unknown type "${type}". Use one of: ${TYPES.join(', ')}.`);
  if (scope !== undefined && !SCOPES.includes(scope)) {
    problems.push(`Unknown scope "${scope}". Use one of: ${SCOPES.join(', ')}, or leave the scope out.`);
  }
  if (!summary.trim()) problems.push('The summary after ": " is empty.');
  if (/^[A-Z][a-z]/.test(summary)) problems.push('Start the summary with a lowercase letter ("add", not "Add").');
  if (/\.$/.test(summary)) problems.push('Do not end the summary with a full stop.');
  if (/^(added|adds|fixed|fixes|updated|updates|removed|removes|changed|changes)\b/i.test(summary)) {
    problems.push('Write the summary in the imperative: "add", "fix", "update", not "added" or "fixes".');
  }
  if (/^(wip|update|fix bug|misc|changes?|stuff)$/i.test(summary.trim())) {
    problems.push('Say what changed; a summary like "update" or "fix bug" does not help a reader.');
  }
  if (first.length > MAX_SUMMARY) problems.push(`The first line has ${first.length} characters; aim for 72 and never pass ${MAX_SUMMARY}.`);
  if (lines.length > 1 && lines[1].trim()) problems.push('Leave one blank line between the summary and the body.');
  return problems;
}

function main() {
  const args = process.argv.slice(2);
  let message;
  let what = 'Commit message';
  if (args[0] === '--file') message = readFileSync(args[1], 'utf8');
  else if (args[0] === '--title') {
    message = args.slice(1).join(' ');
    what = 'Pull request title';
  } else message = args.join(' ');

  if (!message.trim()) {
    console.error('Nothing to check. Pass a message, --file <path> or --title <title>.');
    process.exit(2);
  }
  const problems = checkMessage(message);
  if (problems.length) {
    console.error(`${what} does not follow the commit rules (CONTRIBUTING.md > Commit messages):`);
    for (const p of problems) console.error(`  - ${p}`);
    process.exit(1);
  }
  console.log(`${what} OK.`);
}

if (process.argv[1]?.endsWith('check-commit.mjs')) main();

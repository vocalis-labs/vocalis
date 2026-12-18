# Contributing to Vocalis

Thank you for helping. Bug reports, language fixes, ideas and code are all
welcome. This guide explains how the project works so your contribution can be
merged quickly.

## Standards we follow

Vocalis is an international project, so it uses widely recognised
open-source standards instead of house rules:

| Area | Standard | Where |
|---|---|---|
| Commit messages and pull request titles | [Conventional Commits 1.0](https://www.conventionalcommits.org/en/v1.0.0/) | [Commit messages](#commit-messages) |
| Version numbers | [Semantic Versioning 2.0](https://semver.org/spec/v2.0.0.html) | [Versions and releases](#versions-and-releases) |
| Changelog | [Keep a Changelog 1.1](https://keepachangelog.com/en/1.1.0/), dates in [ISO 8601](https://www.iso.org/iso-8601-date-and-time-format.html) (`2026-12-10`) | [CHANGELOG.md](CHANGELOG.md) |
| Behaviour | [Contributor Covenant 2.1](https://www.contributor-covenant.org/version/2/1/code_of_conduct/) | [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) |
| Security reports | Coordinated disclosure ([ISO/IEC 29147](https://www.iso.org/standard/72311.html)), [CVSS v4.0](https://www.first.org/cvss/v4-0/) | [SECURITY.md](SECURITY.md) |
| Decisions | Roles and lazy consensus | [GOVERNANCE.md](GOVERNANCE.md) |
| Licence | [MIT](LICENSE), [SPDX](https://spdx.org/licenses/MIT.html) identifier `MIT` | [Licensing](#licensing-of-contributions) |
| Editor settings | [EditorConfig](https://editorconfig.org) | [.editorconfig](.editorconfig) |
| Branching | [GitHub flow](https://docs.github.com/get-started/using-github/github-flow): short-lived branches, pull requests into `main` | [Branch names](#branch-names) |

## Language

English is the project language for code, comments, commit messages,
documentation, issues and pull requests, so that everyone can follow along.
If English is hard for you, write in your own language: a maintainer or a
translation tool will help, and nobody will be turned away for it. Text the
app shows to users should be short, plain and easy to translate.

## Ways to help

- **Report a bug** with the [bug form](https://github.com/vocalis-labs/vocalis/issues/new?template=bug_report.yml).
  Please never paste your API key, and remove private text from logs.
- **Suggest a feature** with the [feature form](https://github.com/vocalis-labs/vocalis/issues/new?template=feature_request.yml).
- **Report bad recognition in your language**: tell us the language, what you
  said and what Vocalis typed. Short examples help most.
- **Report an app Vocalis doesn't work in** with the
  [app form](https://github.com/vocalis-labs/vocalis/issues/new?template=app.yml),
  or the "Doesn't work in this app?" button in the Fix-last window or the tray
  menu, which fills in the app for you.
- **Add an app to the compatibility list.** [`compat/apps.json`](compat/apps.json)
  lists the apps where Vocalis works differently. Each entry has the app's
  lower-case file name (`process`, as in Task Manager's Details tab), a `name`,
  and at least one of:
  - `paste`: text is pasted, because the app garbles typed keys;
  - `terminal`: a terminal, where Ctrl+C stops the running program;
  - `private`: the text around the cursor is never read there (password
    managers).

  Add `why` in a few words. `cargo test` checks the file.
- **Pick a first issue.** Issues labelled
  [`good first issue`](https://github.com/vocalis-labs/vocalis/labels/good%20first%20issue)
  are small, say which files to change, and need no Gemini key to test.
- **Send a pull request.** For anything larger than a small fix, open an issue
  first so we can agree on the approach.

## Translating the interface

Each language is one file in `src/shared/lang`, named by its code
(`bn.json` is Bangla). It maps the English text to the translation:

```json
{ "Open Vocalis": "Vocalis খুলুন", "Update to {v}": "{v} সংস্করণে আপডেট করুন" }
```

Keep every `{name}` as it is; Vocalis fills it in. Text that a file
leaves out shows in English.

- **Fix or finish a language:** edit its file.
- **Add a language:** copy `bn.json` to `<code>.json`, translate it, and add
  the language to `LANGUAGES` and `FILES` in `src-tauri/src/i18n.rs`.
- **Add text to the interface:** write it in English inside `t('…')` in a
  page (`i18n::tr` in Rust), and add it to every language file.
  `npm run test:js` lists text that is missing from a file or no longer used.
- **Messages from the app** (errors, the pill's notices) stay plain English
  strings in Rust. Pages show them through `tm()`, which looks the message up
  in the language file. A value inside a message needs a name there:
  `format!("Could not reach {name}", name = …)` matches the entry
  `"Could not reach {name}"`.

## Adding a setting

A setting travels through five places. Follow `trailingSpace` ("Add a space
after each dictation") to see each one in use.

1. **The field.** Add it to `Settings` in `src-tauri/src/types.rs` with a
   `///` comment that says what it does. The page sees it in camelCase
   (`trailing_space` becomes `trailingSpace`). A setting added after a
   release needs `#[serde(default)]` or `#[serde(default = "…")]`, so the
   settings people already saved still load.
2. **The default.** Set it in `defaults()` in `src-tauri/src/store.rs`.
   Pick what is right for most people on a weak PC: off for anything that
   costs time, memory or sends more to the AI provider.
3. **What the page may send.** `sanitize()` in the same file is the only way
   a value from the page gets in. Add the name to the `bools` list, or use
   `clamp_int` for a number (`silenceStopSeconds` keeps 0 to 60) or a fixed
   list of allowed words for a choice. Never store a page value without
   checking it.
4. **Where it acts.** Read it from `settings` where it matters, as
   `controller.rs` does with `settings.trailing_space`. Keep it out of hot
   paths that run for every key or every audio frame unless it must be there.
5. **The switch.** Add a row to the right page in `src/app/app.js`:
   `setRow(t('Title'), t('One sentence on what it does.'), sw(s.trailingSpace, (v) => save({ trailingSpace: v }), t('Short label')))`.
   Add every new English text to each file in `src/shared/lang`
   (see [Translating the interface](#translating-the-interface)).

Then:

- **Tests.** Add a test in `store.rs` that the default is what you meant and
  that `sanitize` refuses a wrong value. Add a controller test when the
  setting changes what gets typed.
- **Backups.** `backup.rs` restores settings through `sanitize`, so a valid
  setting comes back with nothing more to do.
- **Diagnostic report.** If the setting holds nothing personal (no text,
  names, addresses or paths), add its name to `REPORT_SETTINGS` in
  `src-tauri/src/diagnostics.rs`, so bug reports show it. A test checks
  every name in that list is a real setting.
- **Docs.** Mention it in the README if people will look for it, and add a
  line to `CHANGELOG.md` under "Unreleased".

## Project layout

```
src/                  the app's screens (plain HTML, CSS, JavaScript)
  app/                main window: overview, history, settings, ...
  setup/              first-run setup
  overlay/            the recording pill, and problems with Retry
  fixlast/            the Fix-last window (Alt+Shift+F)
  review/             the "ask first" window of a Mode
  shared/             styles, fonts, icons and the bridge to Rust
  shared/lang/        the interface in other languages (see below)
compat/apps.json      apps where Vocalis works differently (see above)
src-tauri/            the app itself (Rust, Tauri 2)
  src/main.rs         windows, tray and the commands the screens can call
  src/win.rs          Win32 helpers (window regions, clipboard, dialogs)
  src/controller.rs   one dictation from key press to typed text
  src/controller/lab.rs  Quality Lab and Run again: re-runs of saved dictations
  src/live.rs         Gemini Live (real-time transcript)
  src/gemini.rs       Gemini REST calls (cleanup, audio fallback, commands)
  src/providers.rs    other writing providers (OpenAI-compatible, Anthropic)
  src/prompts.rs      every prompt sent to Gemini
  src/variables.rs    {date}, {time}, {clipboard} and {cursor} in snippets
  src/lang.rs         language and script checks
  src/memory.rs       learned corrections and dictionary
  src/i18n.rs         interface languages and the tray menu's words
  src/hotkeys.rs      keyboard hook and shortcut state machine
  src/hookwatch.rs    when to install a dead keyboard hook again
  src/diagnostics.rs  the Diagnostics page: checks and dictation timings
  src/input.rs        typing and pasting into other apps
  src/audio.rs        microphone capture
  src/mics.rs         which microphone to use, Bluetooth headset check
  src/store.rs        encrypted settings and history (DPAPI)
  src/backup.rs       password-encrypted backup file (Argon2id + AES-GCM)
  src/filedialog.rs   Windows Open dialog
  src/update.rs       automatic updates from GitHub Releases
  testdata/           golden test cases
  icons/              installer and window icons
assets/               logo and tray icons (made by `npm run assets`)
scripts/              version tool, asset builder, release notes, updater manifest, signing helper
test/                 JavaScript tests
docs/                 design notes
```

More detail: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Set up

Requirements: Windows 10/11, [Rust](https://rustup.rs) stable,
[Node.js](https://nodejs.org) 20+, and the
[Tauri prerequisites](https://tauri.app/start/prerequisites/).

```powershell
npm install
npm run dev
```

You need your own free Gemini API key from
[Google AI Studio](https://aistudio.google.com/apikey) to try dictation.

## Before you open a pull request

Run the same checks CI runs:

```powershell
npm run lint            # rustfmt and clippy, warnings are errors
npm test                # JavaScript and Rust tests
npm run version:check   # version is the same in every file
```

### Testing tips

- `VOCALIS_FAKE_MIC=C:\path\speech.wav` (debug builds only) plays a 16 kHz
  mono WAV as the microphone, for repeatable end-to-end runs.
- `VOCALIS_VERBOSE=1` prints which engine and fallback ran. It never prints
  transcript text.
- Golden cases in `src-tauri/testdata/golden.json` pin prompts, language
  checks and memory behaviour. If you change a prompt on purpose, refresh them
  with `UPDATE_GOLDEN=1 npm run test:rust`, then review the diff.
- Controller behaviour is tested with fake AI and fake Windows layers in
  `controller_tests.rs`; please add a test there for any change in how
  dictation works.

## Code style

- Rust: `cargo fmt`, no clippy warnings, no `unwrap()` on data that comes from
  outside (network, files, user input).
- JavaScript: no frameworks and no build step; keep it plain.
- Comments explain *why*, not *what*.
- User-facing text: short, plain words; say what happened and what to do.
- Never log or store transcript text, audio, or API keys outside the
  encrypted store.

## Contribution rules

1. **Start with an issue.** For anything bigger than a typo or a one-line fix,
   open or find an issue and say you want to work on it, so two people do not
   build the same thing and we can agree on the approach first.
2. **One topic per pull request.** A bug fix does not also reformat files or
   rename things it does not need to. Small pull requests are reviewed fastest.
3. **Tests come with the change.** New behaviour gets a test; a bug fix gets a
   test that failed before the fix. `npm run lint` and `npm test` must pass.
4. **Users come first in the CHANGELOG.** Any change a user can notice gets a
   line under `## [Unreleased]` in [CHANGELOG.md](CHANGELOG.md), written for
   users ("Fixed: text was typed twice after Stop"), not for developers.
5. **No secrets, no personal data.** Never commit API keys, tokens,
   certificates, real transcripts, recordings, or anyone's name, address or
   phone number, not even in tests. Use made-up examples.
6. **You must have the right to contribute the code.** Write it yourself, or
   use code whose license allows MIT distribution and say where it came from.
   You are responsible for everything you submit, including code produced
   with tools, and you must understand and be able to explain it.
7. **New dependencies need a reason.** Each one adds download size and
   attack surface. Explain in the pull request why it is needed.
8. **Be patient and kind.** Maintainers are volunteers. Follow the
   [Code of Conduct](CODE_OF_CONDUCT.md).

## Branch names

Work on a branch of your fork, named `<type>/<short-description>` with the
same types as commit messages:

```
feat/audio-file-transcription
fix/double-typing-after-stop
docs/install-on-windows-10
deps/tauri-2.14
```

## Commit messages

Vocalis follows [Conventional Commits 1.0](https://www.conventionalcommits.org/en/v1.0.0/).
Pull requests are squash-merged, so **the pull request title becomes the
commit on `main`** and must follow these rules too; CI checks it.

### Format

```
<type>(<scope>): <summary>

<body: what changed and why, wrapped at 72 characters>

<footer: Closes #123, BREAKING CHANGE: ...>
```

### Type (required)

| Type | Use it for | Version change |
|---|---|---|
| `feat` | A new feature for users | MINOR |
| `fix` | A bug fix for users | PATCH |
| `perf` | Faster or lighter, same behaviour | PATCH |
| `refactor` | Code change that neither fixes a bug nor adds a feature | none |
| `test` | Adding or correcting tests | none |
| `docs` | Documentation only | none |
| `build` | Build system, installer, dependencies | none or PATCH |
| `ci` | GitHub workflows | none |
| `style` | Formatting only, no code change | none |
| `chore` | Other maintenance, such as release commits | none |
| `revert` | Reverting an earlier commit | depends |

A `!` after the type or scope (`feat(hotkeys)!: ...`) marks a **breaking
change**, which needs a MAJOR version. Explain it in a
`BREAKING CHANGE:` footer.

### Scope (optional, recommended)

The part of Vocalis that changed:

`dictation` `streaming` `hotkeys` `input` `audio` `live` `gemini` `prompts`
`lang` `memory` `store` `ui` `setup` `tray` `installer` `release` `deps`

### Summary (required)

- Imperative mood, as if completing "This commit will ...": *add*, *fix*,
  *remove*, not *added* or *fixes*.
- Starts with a lowercase letter, no full stop at the end.
- Aim for 72 characters for the whole first line; 100 is the hard limit.
- Says what changed for the reader, not how you felt about it: not
  "fix bug" or "update code".

### Body and footer

- Leave one blank line after the summary.
- Explain **why** the change was needed and anything surprising about how.
  The diff already shows what.
- Reference issues in the footer: `Closes #42`, `Refs #17`.
- A `Co-authored-by:` footer is welcome for a real person who wrote part of
  the change.

### Examples

```
feat(streaming): type each word as soon as it is stable

Hands-free mode typed whole sentences. Words are now typed once they
hold still across one 150 ms poll, and each phrase is corrected in
place when it settles.

Closes #12
```

```
fix(input): paste in Notepad instead of typing

Windows 11 Notepad drops and repeats characters of fast SendInput
bursts, in every language and even with 6 ms gaps.
```

```
build(deps): update windows to 0.101
docs: explain the release process
feat(hotkeys)!: use Ctrl + Alt as the default dictation key

BREAKING CHANGE: people who rely on Ctrl + Win must set it again in
Settings > Shortcuts.
```

Not accepted: `update`, `Fixed stuff.`, `WIP`, `feat: Added new feature`,
`misc changes`.

### Check your messages locally

Turn on the repository's commit-message hook once, and git will check every
commit you make:

```powershell
git config core.hooksPath .githooks
```

You can also check any message by hand:
`node scripts/check-commit.mjs "fix(input): paste in Notepad"`.

## Pull requests

- Title: a commit summary as described above, for example
  `fix(input): paste in Notepad instead of typing`.
- Fill in every part of the template and link the issue (`Closes #42`).
- Keep the branch up to date with `main`; a maintainer may ask you to rebase.
- Answer review comments with a new commit rather than a force-push, so the
  reviewer can see what changed. The squash merge keeps `main` tidy.
- Draft pull requests are welcome for early feedback; mark them ready when
  the checks pass.

## Reviewing

- A maintainer gives a first response to every pull request within
  **7 days**: a review, a question, or a note on when it will be reviewed.
- Reviews follow the same checklist for everyone: does it solve the issue,
  is it tested, is it safe (no secrets, no new network access, no weaker
  encryption), is it the simplest change that works, and do the docs and
  CHANGELOG match.
- Comments say what to change and why. Prefix optional suggestions with
  `nit:`; anything without it is expected to be addressed or discussed.
- Anyone may review. Only a maintainer's approval counts toward merging.

## How pull requests are merged

Nothing is merged automatically. The `main` branch is protected by a ruleset:

- every change arrives through a pull request, and open review conversations
  must be resolved;
- force-pushes and branch deletion are blocked, and history stays linear;
- a maintainer (see [CODEOWNERS](.github/CODEOWNERS)) reviews and approves.
  While the project has a single maintainer, GitHub cannot require a second
  person's approval, so that maintainer reviews their own changes against the
  same checklist;
- CI checks must pass. GitHub enforces this once Actions runs for the
  organization ([#12](https://github.com/vocalis-labs/vocalis/issues/12)).

Maintainers **squash-merge** by default, so a pull request becomes one commit
on `main`. A pull request whose commits each stand on their own may be
**rebase-merged** instead. The branch is deleted automatically after merging.

## Automation

Bots help with routine work. None of them approves or merges anything.

| Bot or workflow | What it does |
|---|---|
| Dependabot | Opens pull requests for dependency and GitHub Actions updates, and security alerts |
| Secret scanning | Blocks pushes that contain keys or tokens |
| CodeQL | Scans the code for security problems |
| CodeRabbit | Leaves an AI first-pass review on pull requests (comments only) |
| all-contributors | Keeps the Contributors section of the README; maintainers ask it with `@all-contributors please add @user for code` |
| `ci.yml` | Builds, lints and tests every pull request |
| `pr-title.yml` | Checks that pull request titles follow Conventional Commits |
| `security.yml` | Audits Rust and npm dependencies |
| `scorecard.yml` | Rates supply-chain security practices ([OpenSSF Scorecard](https://scorecard.dev)) |
| `labeler.yml` | Labels pull requests by the files they change |
| `welcome.yml` | Welcomes first-time contributors |
| `stale.yml` | Marks issues inactive for 60 days and pull requests inactive for 30 as `stale`, then closes them 14 days later unless someone replies; security and proposal items are exempt |
| `release.yml` | Builds the installer, portable zip and checksums for a version tag |

## Versions and releases

Vocalis uses [Semantic Versioning](https://semver.org): MAJOR.MINOR.PATCH
(breaking change, new feature, fix), for example `1.2.0`. Vocalis publishes
**stable releases only**: version numbers never carry a suffix.
A version is released when it is complete and tested, and every release is
marked *Latest* on GitHub, which is where installed copies update from.

1. Changes are merged into `main` with a line under `## [Unreleased]` in
   CHANGELOG.md.
2. Before a release, test `main` on a real PC: install a build, dictate in a
   few apps and languages, and check that an installed older version updates
   to it.
3. `npm run version:set -- 1.2.0`, rename `Unreleased` to
   `## [1.2.0] - <date>` (and start a new empty `Unreleased`), merge, then
   tag `main`: `git tag v1.2.0 && git push origin v1.2.0`.
4. A problem found after a release is fixed in the next PATCH version
   (`1.2.1`).

For each tag the release workflow runs the tests, builds the installer and a
portable zip, writes `SHA256SUMS.txt` and `latest.json`, and drafts the
GitHub release with notes taken from CHANGELOG.md
(`scripts/release-notes.mjs`). A maintainer reviews the draft and publishes
it.

For [winget](https://learn.microsoft.com/windows/package-manager/), download
the release's `SHA256SUMS.txt` and run
`node scripts/winget-manifest.mjs 1.2.0 SHA256SUMS.txt out`. It writes the
three manifests (`VocalisLabs.Vocalis`); check them with
`winget validate --manifest out` and send them in a pull request to
[microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) under
`manifests/v/VocalisLabs/Vocalis/1.2.0/`.

### Automatic updates

Installed copies update themselves from the published releases, so every
release must carry two extra files:

- `Vocalis_<version>_x64-setup.exe.sig`, made by `npm run build:release` when
  the updater signing key is set. Installed copies refuse an installer
  without a valid signature, and the signature must name the release's
  version.
- `latest.json`, made by
  `node scripts/updater-manifest.mjs <version> <setup.exe.sig> latest.json`.

The signing key is the project's most sensitive secret: anyone who has it
can ship code to every installed copy. Only the release team keeps it,
outside the repository, with a backup offline. The release workflow reads it
from the `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`
repository secrets. To build a release by hand, set the same two variables
(the first may be the key file's path) and run `npm run build:release`.
If the key is lost, installed copies can no longer update; a new key needs a
release that people install by hand. `npm run build` makes an unsigned build
for testing, which never needs the key.

## Licensing of contributions

Vocalis is licensed under the [MIT License](LICENSE) (SPDX identifier
`MIT`). Contributions are accepted under the same licence ("inbound =
outbound", as in [GitHub's terms of service](https://docs.github.com/site-policy/github-terms/github-terms-of-service#6-contributions-under-repository-license)):
by opening a pull request you confirm that you have the right to submit the
work and that it may be distributed under the MIT License. Code copied from
elsewhere must carry a compatible licence and be credited in the pull
request.

## License

[MIT](LICENSE) © Vocalis Labs and contributors.

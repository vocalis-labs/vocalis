# Contributing to Vocalis

Thank you for helping. Bug reports, language fixes, ideas and code are all
welcome. This guide explains how the project works so your contribution can be
merged quickly.

## Ways to help

- **Report a bug** with the [bug form](https://github.com/vocalis-labs/vocalis/issues/new?template=bug_report.yml).
  Please never paste your API key, and remove private text from logs.
- **Suggest a feature** with the [feature form](https://github.com/vocalis-labs/vocalis/issues/new?template=feature_request.yml).
- **Report bad recognition in your language**: tell us the language, what you
  said and what Vocalis typed. Short examples help most.
- **Send a pull request.** For anything larger than a small fix, open an issue
  first so we can agree on the approach.

## Project layout

```
src-tauri/            the app (Rust, Tauri 2)
  src/main.rs         windows, tray, commands, Windows glue
  src/controller.rs   one dictation from key press to typed text
  src/live.rs         Gemini Live (real-time transcript)
  src/gemini.rs       Gemini REST calls (cleanup, audio fallback, commands)
  src/prompts.rs      every prompt sent to Gemini
  src/lang.rs         language and script checks
  src/memory.rs       learned corrections and dictionary
  src/hotkeys.rs      keyboard hook and shortcut state machine
  src/input.rs        typing and pasting into other apps
  src/audio.rs        microphone capture
  src/store.rs        encrypted settings and history (DPAPI)
  src/testdata/       golden test cases
src/renderer/         the app's screens (plain HTML, CSS, JavaScript)
scripts/              version tool, asset builder, signing helper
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
- Golden cases in `src-tauri/src/testdata/golden.json` pin prompts, language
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

## Commits and pull requests

- One topic per pull request. Keep unrelated formatting changes out.
- Write commit messages in the imperative: "Fix double typing after stop".
- Fill in the pull request template and link the issue it closes.
- Add a line under `## [Unreleased]` in [CHANGELOG.md](CHANGELOG.md) for any
  change users will notice.

## How pull requests are merged

Nothing is merged automatically. The `main` branch is protected:

- every change arrives through a pull request;
- all CI checks must pass;
- a maintainer (see [CODEOWNERS](.github/CODEOWNERS)) must approve, and a new
  push after approval needs a new approval;
- force-pushes and branch deletion are blocked.

Maintainers squash-merge, so your pull request becomes one commit on `main`.

## Versions and releases

Vocalis uses [Semantic Versioning](https://semver.org): MAJOR.MINOR.PATCH
(breaking change, new feature, fix). There are two release channels:

| Channel | Version | Where | For |
|---|---|---|---|
| **Stable** | `1.2.0` | GitHub release marked *Latest* | Everyone |
| **Beta** | `1.2.0-beta.1`, `1.2.0-beta.2`, ... | GitHub release marked *Pre-release* | Testers who want changes early |

Every change reaches users as a beta first:

1. Changes are merged into `main` with a line under `## [Unreleased]` in
   CHANGELOG.md.
2. **Beta:** `npm run version:set -- 1.2.0-beta.1`, rename `Unreleased` to
   `## [1.2.0-beta.1] - <date>` (and start a new empty `Unreleased`), merge,
   then tag `main`: `git tag v1.2.0-beta.1 && git push origin v1.2.0-beta.1`.
   Fixes found while testing go out as `-beta.2`, `-beta.3` and so on.
3. **Stable:** when a beta has had no new problems for about a week,
   `npm run version:set -- 1.2.0`, add a `## [1.2.0]` section that sums up
   all of its betas, merge, and tag `v1.2.0`.

For each tag the release workflow runs the tests, builds the installer and a
portable zip, writes `SHA256SUMS.txt`, and drafts the GitHub release with
notes taken from CHANGELOG.md (`scripts/release-notes.mjs`). Betas are marked
*Pre-release* automatically and never become *Latest*. A maintainer reviews
the draft and publishes it.

## License

By contributing you agree that your contribution is licensed under the
[MIT License](LICENSE).

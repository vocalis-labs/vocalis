<div align="center">

<img src="assets/icon.png" width="96" alt="Vocalis logo">

# Vocalis

**Speak in any language. Clean text appears at your cursor, in any Windows app.**

Open-source voice typing for Windows: hold a key and talk, or talk hands-free and watch
the words appear as you speak. Vocalis removes the "um"s, fixes punctuation, understands
when you mix languages, and types the result where you are writing.

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Stable 1.31.0](https://img.shields.io/badge/stable-1.31.0-1f1c18.svg)](https://github.com/vocalis-labs/vocalis/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/vocalis-labs/vocalis/total?label=downloads)](https://github.com/vocalis-labs/vocalis/releases)

[Download](#install) · [Features](#features) · [How it works](#how-it-works) · [Privacy](#privacy) · [Build from source](#build-from-source) · [Contributing](CONTRIBUTING.md)

<br>

<img src="docs/screenshots/demo.gif" width="560" alt="Vocalis typing into an empty text window while someone speaks: an English sentence, then a Bangla sentence, then a Bangla sentence with English words. A small recording pill with a live caption sits at the bottom.">

<sub>Hands-free dictation: the words appear as they are spoken, then each sentence is tidied up.
The voice is a synthetic sample, played into Vocalis's test microphone.</sub>

Created by [Sakebul Islam](https://github.com/Sakebul-islam) · Built with Rust and Tauri

</div>

---

## Why Vocalis

- **Types while you talk.** In hands-free mode every word lands at the cursor as you say it,
  and each sentence is tidied up in place when you pause.
- **Made for people who mix languages.** Say "আজকে meeting টা cancel হয়ে গেছে" and get exactly
  that: Bangla in Bangla letters, English in English letters. Works the same for Hindi,
  Urdu, Arabic, Spanish and 100+ other languages.
- **Bring your own key, keep your data.** Vocalis talks only to Google's Gemini API with
  your own (free) key. There is no Vocalis server and no account. History stays on your
  PC, encrypted with your Windows login.
- **Small and fast.** A native Rust app with a 6 MB installer; no Electron, no background services.
- **Open source** under the MIT license.

## Install

1. Download `Vocalis_x.y.z_x64-setup.exe` from the [latest release](https://github.com/vocalis-labs/vocalis/releases/latest).
2. Run it. It installs for your user only (no admin rights) and adds Microsoft WebView2 if
   Windows lacks it.
3. Setup opens by itself:
   - Paste a free Gemini API key from [Google AI Studio](https://aistudio.google.com/apikey).
   - Pick the languages you speak.
   - Read three short paragraphs aloud so Vocalis can check how it hears you.
4. That's it: new versions install themselves. Vocalis checks every few hours and updates
   when you are not dictating (Settings > Updates).

> **About the Windows warning.** Until the project has a code-signing certificate,
> SmartScreen may show "Windows protected your PC". Choose *More info* > *Run anyway*.
> Every release lists the installer's SHA-256 checksum so you can verify the download.

Requirements: Windows 10 or 11 (64-bit), a microphone, an internet connection.

<img src="docs/screenshots/history.png" width="820" alt="Vocalis History page with dictations in English, Bangla and Banglish, each with the app it was typed into, the word count and the length">

<sub>History keeps every dictation with the app it went to. These are example dictations.</sub>

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/setup.png" alt="Vocalis setup: create a free Gemini API key, then paste it, followed by the list of shortcuts"></td>
    <td width="50%"><img src="docs/screenshots/about.png" alt="Vocalis About page with the version, a Check for updates button, and the creator and contributors with their GitHub pictures"></td>
  </tr>
  <tr>
    <td align="center"><sub>Two steps to start: a free key, pasted once</sub></td>
    <td align="center"><sub>About: updates on demand, and the people behind Vocalis</sub></td>
  </tr>
</table>

## Use it

| Shortcut | What it does |
|---|---|
| Hold `Ctrl` + `Win` | Talk while holding; the text is typed when you let go |
| Double-tap `Ctrl` + `Win` | Hands-free: words are typed as you speak; press `Ctrl` + `Win` once to stop |
| Hold `Ctrl` + `Win` + `Alt` | Command mode: select text first, then say what to do with it ("make this more polite", "translate to English") |
| `Alt` + `Shift` + `Z` | Paste your last dictation again |
| `Alt` + `Shift` + `F` | Fix last: undo, put back the words as heard, or edit what was just typed |
| `Esc` | Cancel |

To remove what you just dictated, dictate only "scratch that" (or "মুছে দাও").
It works like Fix last: in the same app, if you have not typed since.

Voice macros (Snippets page) run steps you build when you say their name alone: for
example "send it" types a sign-off and presses Ctrl+Enter. The steps are keys, text and
waits that you set in the editor; nothing you say is ever turned into key presses, and
the Windows key and shortcuts that switch apps are not allowed.

While recording, the small pill at the bottom of the screen has buttons: **✕** cancel,
**↺** start over, **✓** finish now. All shortcuts can be changed in Settings, and so can the
pill's look: five ready-made looks (Classic, Light, Ocean, Compact, High contrast) or your own
colours, size, shape and place at the top or bottom of the screen.

## Features

**Dictation**
- Hold-to-talk and hands-free modes, word-by-word streaming, live caption above the pill.
- Optional: stop hands-free by itself after a few seconds of quiet, or press the shortcut once to start and again to stop.
- AI cleanup: removes fillers and stutters, keeps only your final version when you correct
  yourself ("at 5, no, at 6"), adds punctuation, formats lists, numbers, emails and dates.
- Modes: how Vocalis writes in each app or website: casual in chat apps, formal in email, exact in code editors. A Mode can also have its own instructions, language, Gemini model, type or paste, and press Enter after the text (to send a chat message). Give a Mode its own shortcut to use it in any app, for example a translate Mode. Turn on Ask first to check, change, copy or drop the text before it goes in. Start from a recipe (formal email, Bangla office letter, meeting notes, commit messages and more), or share a Mode as a recipe file. Recipes hold no code: see [packs/](packs/README.md).
- Speech to text on this PC (optional; Gemini is the default): your voice is written on your
  computer, so the recording never leaves it and dictation works offline and without a key.
  Whisper for 99 languages, smaller, faster models for English and Bangla, and optional larger
  ones (Parakeet, Whisper turbo, Omnilingual for 1,600 languages), picked by your languages. Small downloads (from 28 MB), chosen for your PC, checked before every use. See
  [docs/LOCAL-ENGINE.md](docs/LOCAL-ENGINE.md).
- Command line and MCP server (off by default): scripts and AI agents such as Claude Code ask
  Vocalis for one dictation or a file's transcript. See [docs/COMMAND-LINE.md](docs/COMMAND-LINE.md).
- Agent brief style: thinking out loud to an AI assistant becomes a clear prompt, goal first, then the details and requirements, with every fact kept and nothing added.
- Command mode to rewrite, translate or reply to selected text by voice.
- Translation: speak one language and type another, or type Bangla as "Banglish", Hindi as
  "Hinglish" and Urdu as Roman Urdu.
- Dictionary with term packs you can switch on (Bangladesh's districts, banks and mobile
  banking, government terms), plus import from and saving to a text file.
- Bangla writing controls: keep আপনি, তুমি or তুই, and চলিত or সাধু, even when you say
  another form; write English words inside Bangla or Hindi in English letters, in Bangla or
  Hindi letters (মিটিং), or translated. Each Mode can choose its own.

**Languages**
- Automatic detection of 100+ languages, or choose up to eight you speak.
- Catches the recognizer writing a language in the wrong script (for example Bangla in
  Hindi letters) and rechecks it against the recording.
- English words inside other languages stay in English letters.
- Bangla numbers: spoken amounts, dates, years, times and phone numbers are written as
  digits (পাঁচশো টাকা → ৫০০ টাকা, বিকেল তিনটায় → বিকেল ৩টায়), in Bangla or English digits.
  Small counts such as একটা stay words. Works on this PC, after Gemini's cleanup.

**Learns from you**
- Personal dictionary for names and terms. Names you correct twice are suggested for it.
- Fix a word once in History and Vocalis fixes it from then on.
- Continue the sentence (optional, off by default): Vocalis can send the text around the cursor with a dictation, so new words continue what is already there, with no capital letter mid-sentence and names spelled the same way.
- Snippets: say a short trigger ("my address") to type a longer text. A snippet can hold `{date}`, `{time}`, `{clipboard}` and `{cursor}`; they are filled in on your PC, and the clipboard text is never sent to Gemini.

**Reliable**
- Several API keys with automatic round-robin when one runs out of quota.
- Every recording is kept (encrypted) until it is typed; a failed dictation can be retried.
- Works in browsers, Office, chat apps, terminals and code editors; pastes where an app mishandles typed keys.
- Optional: mute music and videos while you dictate.
- If Windows drops the keyboard hook (after sleep, say), Vocalis installs it again by itself. Settings > Diagnostics checks your key, models, microphone and shortcut. Save report there writes those checks and your setup, with nothing personal, to a file to attach to a bug report.
- Settings > Quality Lab compares the ways Vocalis can write your words, using dictations you corrected in History (with recordings kept), and shows each dictation beside your correction with the differences marked. It asks first, because the recordings are sent to Gemini again. The results show only on that page while Vocalis is open; nothing is saved.
- In History, **Run again** writes one dictation again with another style or model and shows it beside the text it has now. It shows the rough cost and asks first; nothing is typed or saved.

**Private**
- Encrypted history with search, edit, retry, pins and export to Markdown, JSON or SRT
  subtitles; automatic deletion after a period you choose (pinned dictations stay), or no
  history at all.
- Transcribe a file: drop an audio or video file (MP3, M4A, WAV, MP4, MOV and more, up to
  2 GB) and get the text, with times, speaker labels if you like, and SRT subtitles. The file
  goes to Gemini with your key and is deleted there when the transcript is done.
- Question marks from your tone (off by default): a voice rising at the end turns a
  sentence that can be a question into one, even without a question word.
- Commands inside dictation (off by default): start with "Vocalis," and the rest is a
  command on the selected text, as with the Command shortcut.
- Ask Mode: hold its shortcut, ask a question, and Gemini answers with Google Search in a
  small card, with sources and Read aloud. Nothing is typed unless you choose Type it.
- History > Last 30 days: words per day, the busiest day and the apps you dictate into most.

## How it works

```
 microphone ──► Gemini Live (real-time transcript) ──► live caption / hands-free typing
      │                                   │
      └──► encrypted recording            └──► Gemini (cleanup, language check) ──► text at your cursor
                       │
                       └──► used again only for a retry or when the live transcript looks wrong
```

The app is written in Rust with [Tauri 2](https://tauri.app). Keyboard hooks, typing,
clipboard and audio capture use the Windows APIs directly. The screens are plain
HTML, CSS and JavaScript. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for details.

## Privacy

- With Speech to text set to On this PC, the recording is written on your PC and never
  sent anywhere; only the written text goes to the writing model, and only when you have a
  key and clean-up or translation is on. The engine and models are downloaded once from
  GitHub (vocalis-labs/vocalis) and Hugging Face, pinned to fixed versions and checked
  against SHA-256 hashes built into Vocalis.
- With Automatic, the recording goes to Gemini first, as below; when Gemini fails, the same
  recording is written on your PC and sent nowhere else.
- Otherwise, audio and text go only to Google's Gemini API, using your API key, under
  [Google's terms](https://ai.google.dev/gemini-api/terms). With a free key Google may use
  the data to improve its products; use a paid key if that matters to you.
- If you choose another writing provider in Settings (an OpenAI-compatible server or
  Anthropic), the text to clean up goes to that provider with your key for it, under its
  terms. A key is only ever sent over `https://`, or `http://` to a server on your own PC.
- **Getting a key without copying it.** "Sign in with OpenRouter" (Settings > Writing)
  opens OpenRouter in your browser; once you allow Vocalis there, the key comes back by
  itself (OAuth with PKCE, through a port on your own PC only) and is saved encrypted.
  For Gemini, OpenAI, Anthropic and Groq, "Get a key" opens their key page; when you
  come back to Vocalis, a key you copied there fills the box by itself. Vocalis reads the
  clipboard only then, and takes it only if it looks like that provider's key.
- If you turn on "Use the text around the cursor" (Settings > Dictation, off by
  default), up to 300 characters before the cursor and 100 after it go to Gemini with
  each dictation. It is never read from a password field, a terminal or a password
  manager.
- A file you transcribe (Transcribe a file) is uploaded whole to Gemini's file storage
  with your key and deleted from it as soon as the transcript is done; Google removes such
  files after 48 hours in any case. The transcript itself stays on your PC.
- A question you ask in an Ask Mode is sent to Gemini with Google Search turned on, so
  Google may use it to search the web. Read aloud sends the answer to Gemini's speech model.
- Your keys, settings, history and recordings are stored on your PC only, encrypted with
  Windows DPAPI (tied to your Windows account).
- Incognito (in the tray or the sidebar) keeps nothing about your dictations on your PC
  until you turn it off or quit Vocalis: no history, recordings, stats or learning. The
  recording still goes to Gemini (or stays on your PC with On this PC) to be written.
- "Lock History with Windows Hello" (Settings > Privacy, off by default) asks for your
  face, fingerprint or PIN before History opens, for 15 minutes or until you close the
  window. It keeps away someone at your unlocked PC; it is a convenience, not a security
  boundary, since History is encrypted for your Windows account either way.
- A backup file (Settings > Privacy) is encrypted with a password you choose. It never
  holds your API key or recordings, and holds your history only if you tick it. Nothing
  is uploaded: you save the file where you want it.
- Sync between your PCs (Settings > Privacy, off by default) keeps one file in a folder
  you choose, encrypted with a password you choose. It holds your dictionary, snippets
  and corrections only, never your API key, settings, history or recordings. Vocalis has
  no server: your own cloud client (OneDrive, Google Drive, Dropbox) moves the file.
- Vocalis has no telemetry, no analytics and no server of its own. Update checks only
  download the release list from GitHub.

## Build from source

You need [Rust](https://rustup.rs) (stable), [Node.js](https://nodejs.org) 20 or newer, and
the [Tauri prerequisites for Windows](https://tauri.app/start/prerequisites/).

```powershell
git clone https://github.com/vocalis-labs/vocalis.git
cd vocalis
npm install
npm run dev     # run a debug build
npm test        # JavaScript and Rust tests
npm run build   # release build and installer in src-tauri/target/release/bundle/nsis/
                # (not signed for the updater; that needs the project's key)
```

More in [CONTRIBUTING.md](CONTRIBUTING.md): project layout, test tools (a WAV file can act
as the microphone), code style and the release process.

## Contributing

Bug reports, translations, ideas and pull requests are welcome from everyone.
The project follows international open-source standards:
[Conventional Commits](https://www.conventionalcommits.org) for commit messages,
[Semantic Versioning](https://semver.org) with stable releases only,
[Keep a Changelog](https://keepachangelog.com), and the
[Contributor Covenant](https://www.contributor-covenant.org) code of conduct.

- [CONTRIBUTING.md](CONTRIBUTING.md): how to contribute, commit rules, review and releases
- [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md): how we treat each other
- [GOVERNANCE.md](GOVERNANCE.md): roles and how decisions are made
- [SECURITY.md](SECURITY.md): report vulnerabilities privately, never in a public issue
- [packs/](packs/README.md): add a recipe, a ready-made Mode, with no code

## Contributors

Thanks to everyone who helps build Vocalis ([emoji key](https://allcontributors.org/docs/en/emoji-key)).
Maintainers add people with a comment such as
`@all-contributors please add @username for code, doc`.

<!-- ALL-CONTRIBUTORS-LIST:START - Do not remove or modify this section -->
<!-- prettier-ignore-start -->
<!-- markdownlint-disable -->
<table>
  <tbody>
    <tr>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/Sakebul-islam"><img src="https://avatars.githubusercontent.com/u/55052560?v=4?s=80" width="80px;" alt="Sakebul Islam"/><br /><sub><b>Sakebul Islam</b></sub></a><br /><a href="https://github.com/vocalis-labs/vocalis/commits?author=Sakebul-islam" title="Code">💻</a> <a href="#design-Sakebul-islam" title="Design">🎨</a> <a href="https://github.com/vocalis-labs/vocalis/commits?author=Sakebul-islam" title="Documentation">📖</a> <a href="#infra-Sakebul-islam" title="Infrastructure (Hosting, Build-Tools, etc)">🚇</a> <a href="#maintenance-Sakebul-islam" title="Maintenance">🚧</a> <a href="#projectManagement-Sakebul-islam" title="Project Management">📆</a></td>
    </tr>
  </tbody>
</table>

<!-- markdownlint-restore -->
<!-- prettier-ignore-end -->

<!-- ALL-CONTRIBUTORS-LIST:END -->

## License

[MIT](LICENSE) © 2026 Vocalis Labs and contributors.
Fonts: Instrument Sans, Noto Sans Bengali and Geist Mono (SIL Open Font License). Icons: Lucide (ISC).

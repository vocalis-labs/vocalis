# Architecture

Vocalis is a single Windows process written in Rust with Tauri 2. It has four
small web windows (main app, recording pill, notifications, first-run setup)
and does everything else in Rust.

## One dictation

```
key press ─► hotkeys.rs ─► controller.rs: start
                             ├─ audio.rs: microphone, 16 kHz mono
                             ├─ live.rs: stream audio to Gemini Live, get transcript segments
                             └─ encrypted copy of the recording (for retry and fallback)
key release ─► controller.rs: stop
                             ├─ lang.rs: is the transcript in a language the user speaks,
                             │           in the right script?
                             │     no ─► gemini.rs: transcribe the recording instead
                             ├─ gemini.rs + prompts.rs: cleanup (fillers, punctuation, style)
                             ├─ memory.rs: apply learned corrections
                             └─ input.rs: type (or paste) into the window that had focus
```

Every step has a fallback: if cleanup fails, the raw transcript is typed and
the entry is marked for retry; if the live stream breaks, the recording is
transcribed; if every API key is out of quota, the recording is kept so the
user can retry later.

## Hands-free streaming

In hands-free mode the controller polls the live transcript every 150 ms. A
word is typed once it has stayed the same across one poll. When Gemini marks a
phrase as final (after a 700 ms pause), the phrase is cleaned up and the typed
words are corrected in place: Vocalis backspaces only the part that differs and
types the rest. If the focused window changes, Vocalis stops touching the
screen and the remaining text is delivered normally.

## Mixed languages

Speech recognizers tend to write English words in the script of the main
language (for example "ইউনিভার্সিটি" for "university"). When the transcript has
a non-Latin script and English is one of the user's languages, a short,
focused Gemini call rewrites only the English words in English letters. The
result is used only if it keeps the rest of the text: its length must be
within 0.6 to 1.5 times the original, and at least half of the native script
must remain.

## Typing into other apps

`input.rs` sends Unicode keystrokes with `SendInput`. Apps that mishandle fast
keystrokes (currently Windows 11 Notepad) get a paste instead; the clipboard
is restored afterwards and the pasted text is kept out of clipboard history.

## Speech to text on this PC

With `speechEngine` set to `local`, the controller opens no Live stream and
streams nothing while you talk. When the recording stops, `local.rs` picks a
model (`route`: by the person's languages among the downloaded models, unless
one was chosen) and hands the recording to its engine on a blocking thread:
`whisper.rs` for Whisper, `sherpa.rs` for the one-language models. The text
then takes the same path as a live transcript, except that the recording is
never sent: clean-up gets the text only, and only when a writing model has a
key. Both engines are loaded with `libloading` and mirror their C structures
(checked by layout tests); `local.rs` pins, downloads, verifies and caches the
files and keeps one model loaded at a time. See
[LOCAL-ENGINE.md](LOCAL-ENGINE.md).

## Storage and security

- `store.rs` keeps settings, API keys, history and recordings in the user's
  app-data folder, encrypted with DPAPI (`dpapi.rs`) for the current Windows
  account.
- The web windows can only call the commands registered in `main.rs`;
  `capabilities/default.json` grants nothing else. The pages run under a
  strict Content Security Policy with local fonts and no remote code.
- The only network destinations are the Gemini API, the writing provider
  the person chose in Settings (if not Gemini; `providers.rs`), and, for
  updates, the project's GitHub Releases.
- Incognito is a flag in `store.rs` that is never saved: while it is on,
  `add_history`, `add_stats` and `note_language` keep nothing.
- `hello.rs` asks for Windows Hello (`IUserConsentVerifierInterop`, owned by
  the app window) when History is locked. `main.rs` refuses every command that
  reads, changes or exports History until it passes, for 15 minutes or until
  the window closes. A convenience against someone at an unlocked PC, not a
  security boundary: the data stays DPAPI-encrypted as before.
- `sync.rs` keeps the dictionary, snippets and corrections the same on
  several PCs through one file in a cloud folder (the backup format, kind
  `vocalis-sync`). A three-way merge against the lists after the last sync
  carries deletions; this PC wins when both changed the same entry. A
  background thread looks at the lists every 5 s and at the file every 30 s,
  and runs Argon2id only when there is something to sync.
- `macros.rs` checks voice macros (a fixed list of keys without the
  Windows key, text, waits) and finds one by the whole dictation. They live
  in `macros.bin`, set only by the editor's `macros_save`, never by settings,
  backup, sync or the local API. `controller/spoken.rs` runs them.
- `diagnostics.rs` builds the Diagnostics page and the saved report
  (`diagnostics_save`). Settings enter the report only through the
  `REPORT_SETTINGS` allowlist, so a new setting stays out until it is added;
  lists are counted, never copied. The report is written where the person
  picks and is never sent.
- `oauth.rs` gets AI keys without copying them by hand: OpenRouter's OAuth
  with PKCE (S256), listening on 127.0.0.1 and ::1 on a random port for
  five minutes, taking only the answer with its own `state`, and swapping
  the code for a key over HTTPS. For other providers `key_on_clipboard`
  returns the clipboard only when it has the shape of that provider's key.
- `recipes.rs` reads recipes, Modes shared as JSON (`packs/`). A recipe holds
  no code. It becomes a Mode only through `store::clean_mode`, the check every
  saved Mode passes, after the person has seen what it sets. Its text has the
  data-block tags removed (`prompts::fence`), and it cannot set the model,
  the shortcut or the insert method.

### Reviewed and not built

- **A phone as the microphone.** A phone browser gives a page the
  microphone only over HTTPS, so the PC would need a certificate the phone
  trusts: either a warning the person learns to click through, or a root
  certificate installed on the phone, whose key on the PC could then
  intercept the phone's traffic. Listening on the network also needs a
  firewall rule that a per-user, no-admin install cannot add, and it would
  put a door on every Wi-Fi the laptop joins into a program that types into
  any window, terminals included. A relay server would send the audio
  through a third party instead. Vocalis answers only on 127.0.0.1
  (`local_api.rs`) and records from the PC's own microphones.
- **Learning by itself whether typing works in an app.** It would have to
  type test text into the person's own windows. The compatibility list
  (`compat/apps.json`), the field check before typing and the "Doesn't work
  in this app?" button cover the apps reported so far.

## Updates

- `update.rs` uses the Tauri updater. An installed copy checks a minute after
  it starts and every six hours, reading `latest.json` from the release
  marked *Latest*.
- The installer is downloaded only from this repository's releases and must
  carry a valid signature from the updater key, and the signature must name
  the same version as the manifest (`requireSignedVersion`), so an old
  release cannot be passed off as a new one.
- Vocalis installs the update silently once nothing has been dictated for two
  checks in a row, saves its data, and lets the installer start it again. A
  small `updated.json` in the data folder tells the new version to stay in
  the tray (or reopen the window) and to say what was installed.
- The portable build (no `uninstall.exe` next to it) and debug builds never
  replace themselves.

## Keeping the shortcut alive

Windows removes a low-level keyboard hook that answers too slowly, and gives
no notice. A watcher thread (`hookwatch.rs` decides, `hotkeys.rs` acts) looks
at the PC every two seconds. After the person has used the keyboard or mouse,
it injects one test key carrying its own tag; the hook counts and swallows
it. If the count does not move within a second, the hook is installed again.
A tick that comes much later than planned means the PC slept, which also
reinstalls the hook. Nothing is injected while the PC is idle, so the
watcher can never keep it awake, and after three reinstalls in a row that do
not help it stops trying until the next wake-up.

## Tests

- `controller_tests.rs` drives the whole dictation flow with fake AI and fake
  Windows layers (hold, hands-free, streaming, retries, focus changes, key
  rotation, speaker muting).
- `testdata/golden.json` holds about 4,600 recorded input/output pairs for
  prompts, language checks and memory, so behaviour changes are visible in
  review.
- `test/*.test.js` covers the setup screen's word matching.

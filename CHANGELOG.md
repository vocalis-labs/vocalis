# Changelog

All notable changes to Vocalis are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/): MAJOR for breaking changes,
MINOR for new features, PATCH for fixes. Every release is a stable
release.

## [Unreleased]

## [1.37.0] - 2026-12-18

### Added
- Spanish interface language in Settings > App language.

## [1.36.0] - 2026-12-18

### Changed
- **Faster when this PC writes your voice.**
  - "Type while I speak" now works with this PC's engine too. Each sentence
    is written here as soon as you pause, and typed while you go on
    talking, so only the last sentence is left when you stop. The recording
    still never leaves the PC; with clean-up on, only each sentence's text
    goes to Gemini.
  - The language detector and every model your languages need load as soon
    as you start talking, not after you stop. The first dictation after a
    pause went from 2.6 s to 0.5 s of writing (measured).
  - Whisper uses up to 6 processor threads instead of 4 on PCs with 12 or
    more. On an i5-14400, 16 s of English went from 2.8 s to 2.1 s.
  - The connection to Gemini opens while you talk, saving its 0.2 s
    handshake when the text is sent.

## [1.35.0] - 2026-12-18

### Fixed
- **Speaking more than one language on this PC works.** With several
  languages chosen, Vocalis first hears which of *your* languages you are
  speaking, then sends the dictation to the model that writes it best.
  Bangla goes to the Bangla model even when a Whisper model is picked, and
  Hindi and Arabic go to Omnilingual when it is downloaded. Before, Whisper
  guessed among 99 languages and wrote Bangla in Hindi letters or English
  letters. Measured on 40 real recordings for someone who speaks Bangla and
  English: Bangla went from 113% wrong words to 19%, and from 8.3 s to 0.7 s
  per dictation. English was 5%. Settings asks for every download this needs.
- Quiet microphones and hum: the recording is filtered and brought to a steady
  level before it is written on this PC, as it already was for Gemini. With a
  quiet phone-band microphone, Bangla errors fell from 80% to 59%.
- Settings rows no longer squeeze their text into a narrow strip beside a
  small button, or beside nothing, in a narrow window.
- The privacy line at the end of Settings no longer says your audio goes to
  Gemini when your voice is written on this PC.

### Changed
- Each language now shows how well each model writes it, from tests on real
  voices in 14 languages, clean, in background talk and through a bad
  microphone (docs/LOCAL-ENGINE.md, "Real voices"). There is a new "fair"
  grade between good and poor.
- The local Whisper runtime is a new build that can detect the language.
  Vocalis downloads it again by itself (2 MB) for anyone who already has a
  Whisper model.

## [1.34.0] - 2026-12-18

### Added
- Voice macros can press punctuation keys (- = , . / ; ' [ ] \\ `), for
  shortcuts such as Ctrl+/ to comment a line in a code editor.
- The compatibility list knows more SSH clients and terminals (PuTTY,
  KiTTY, MobaXterm, SecureCRT, Xshell, Termius, Warp), where Vocalis never
  presses Ctrl+C, and more password managers (NordPass, Password Safe),
  where it never reads the text around the cursor.

## [1.33.0] - 2026-12-18

### Changed
- **Vocalis picks the speech model itself.** With "On this PC" or Automatic,
  Settings shows one line: the single model chosen for your languages and
  this PC (for Bangla and English, the 28 MB Bangla model), with one
  download button. Choosing "On this PC" starts that download by itself. If
  you picked a model that writes one of your languages poorly, Vocalis says
  so and offers the right one. The full list of models is folded under
  "Advanced: choose a model yourself".
- **Settings sections fold.** Each section shows only its title until you
  open it, so the one you need is a click away instead of a long scroll.
  "Open all" unfolds them all, and links such as "Change shortcuts" open the
  section they point to.

## [1.32.0] - 2026-12-18

### Added
- **One-click AI keys.** "Sign in with OpenRouter" (Settings > Writing) opens
  OpenRouter in the browser; after you allow Vocalis, the key comes back by
  itself and OpenRouter becomes the writing provider. "Get a key" buttons
  open the key pages of Gemini, OpenAI, Anthropic and Groq, and a key copied
  there fills the box when you come back to Vocalis. The clipboard is read
  only then and only a key-shaped text is taken.
- **Live connection count** (Settings > Diagnostics, and the saved report):
  how many dictations streamed to the live model and how many of them lost
  the connection, counts only and none in incognito. It tells whether
  reconnecting mid-dictation is worth building; until then, a dictation
  whose connection broke is written from the recording, as before.

### Changed
- The roadmap's word-level vote between engines was measured and not added:
  two engines gained nothing on the Bangla test set and three gained 4.9%
  for three times the work (docs/LOCAL-ENGINE.md).

## [1.31.0] - 2026-12-18

### Added
- **Diagnostic report** (Settings > Diagnostics > Save report): runs the
  checks and saves them with the timings, the Windows version, memory,
  processor count, downloaded local models, how many items each list holds
  and how Vocalis is set up, to a file you attach to a bug report yourself.
  Settings go in through a fixed list, so dictated text, keys, word lists,
  snippets, Modes, app names, window titles, server addresses and paths
  never do. Nothing is sent anywhere.
- `scripts/winget-manifest.mjs` writes the winget manifests for a release.
- CONTRIBUTING: a guide to adding a setting, and a pointer to the
  `good first issue` list.

### Changed
- The roadmap's one-model trial: Gemma 4 E2B wrote the Bangla test set with
  more errors than the Bangla model Vocalis uses, six times slower, from a
  3.2 GB download, so it was not added (docs/LOCAL-ENGINE.md).

## [1.30.0] - 2026-12-18

### Added
- **Voice macros** (Snippets page): say a macro's name alone and Vocalis
  presses the keys, types the text and waits as you set it up in the
  editor. A sentence that contains the name is typed as usual. Steps come
  only from the editor, never from what was said, and macros are kept
  apart from settings, so a backup, sync or recipe cannot add one.

## [1.29.0] - 2026-12-18

### Added
- **Sync between your PCs** (Settings > Privacy): your dictionary,
  snippets and corrections stay the same on every PC, through a folder
  that OneDrive, Google Drive or Dropbox already syncs. The file is
  encrypted with your password and never holds your API key, settings,
  History or recordings. A word deleted on one PC is deleted on the
  others; the first sync adds what each PC has and loses nothing.

## [1.28.0] - 2026-12-18

### Added
- **Incognito** (tray, or the sidebar): nothing about your dictations is
  kept on this PC (no History, recordings, stats or learning) until you
  turn it off or quit Vocalis. The pill shows it while you record.
  Typing, Fix last and "scratch that" keep working.
- **Lock History with Windows Hello** (Settings > Privacy, off by
  default): your face, fingerprint or PIN before History opens. Export,
  backups and the Quality Lab are locked too. It stays open for 15 minutes
  or until you close the window.

### Fixed
- Fix last did nothing with History turned off.

## [1.27.0] - 2026-12-17

### Added
- **Take back by voice** (Settings): say only "scratch that" or "মুছে দাও"
  to remove your last dictation. It works like Fix last: only in the same
  app, and only if you have not typed since. Otherwise the text stays and
  Vocalis says why. A fixed list of phrases decides, never the writing
  model, and a sentence that merely contains the words is typed as usual.
  On by default.

## [1.26.0] - 2026-12-17

### Added
- **Recipes** (Settings > Modes > Recipes): ready-made Modes for email,
  Bangla office letters, meeting notes, commit messages, Banglish chat and
  clinical notes, or a Mode someone shared as a file. A recipe holds no
  code. You see everything it sets before it is added, and it never picks
  the model, the shortcut or how text goes in.
- **Save as recipe** on every Mode, to share it as a small file. Its
  shortcut and model stay on your PC.
- **Words to spell right** in a Mode: names and terms that join the
  Dictionary while that Mode is used.

## [1.25.0] - 2026-12-17

### Added
- **Speech detector for pauses** (Settings > Hear pauses by): Silero VAD
  tells your voice from fans, typing and music. It decides when a hands-free
  recording stops and where a sentence ends. Measured with noise: 59% fewer
  early, missed or misplaced stops than loudness. Optional: a 20 MB download
  (0.6 MB with a specialist model's runtime). Loudness stays the default.

### Changed
- Vocalis started in the tray no longer loads its main window until it is
  opened, and a closed main window frees its memory after two minutes.

## [1.24.0] - 2026-12-17

### Added
- **Automatic speech to text** (Settings > Speech to text > Automatic):
  Gemini first, with the live caption. When Gemini is offline, out of quota,
  refuses the key, fails or takes over 10 seconds after you stop, the same
  recording is written on this PC instead, and History marks it
  `local-fallback`. Without a key, everything is written on this PC. Needs a
  downloaded local model.
- Back on Gemini, Settings shows the space the downloaded local models take
  and deletes them on request.

## [1.23.0] - 2026-12-17

### Added
- **Larger local models, optional:** Parakeet v3 (641 MB) writes English and
  24 European languages, the most accurately of all (0.0% word error, and the
  best at question marks); Whisper turbo (547 MB) for languages other than
  English on strong PCs; Omnilingual (349 MB) for 1,600 languages, including
  those Whisper does not know. Automatic picks them by your
  languages. A model that needs more memory than your PC has is not offered,
  and none is loaded when free memory is short.
- Bangla written by the local Bangla or Omnilingual model ends with "।", or
  "?" after কি, কী or নাকি.

### Not added
- Offline clean-up with a small language model (Qwen3.5 0.8B and 2B): it
  changed words or added little more than a full stop, at seconds per
  dictation. The measurements are in docs/LOCAL-ENGINE.md.

## [1.22.0] - 2026-12-17

### Added
- **Bangla and English models for the local engine.** Whisper cannot write
  Bangla (above 100% word error on real Bangla recordings, in Latin or
  Devanagari letters). A 28 MB Bangla model now writes it in Bangla letters
  (19% word error, 6% character error, on the same recordings), and a 42 MB
  English model writes English as accurately as Whisper base, about 9 times
  faster. Both run on an 18 MB engine downloaded with the first of them.
- **Automatic model choice** by your languages: Bangla goes to the Bangla
  model, English alone to the English one, everything else to Whisper.
  Settings shows how the model in use writes each of your languages (good or
  poor where measured). Deleting the last model that needs an engine deletes
  the engine too.
- **Quality Lab compares On this PC** with the Gemini engines once a local
  model is downloaded.

## [1.21.0] - 2026-12-17

### Added
- **Speech to text on this PC** (Settings > Speech to text > On this PC;
  Gemini stays the default). Whisper writes your voice on your computer after
  you stop: the recording never leaves it, and dictation works without the
  internet or an API key. With a key, only the text goes to the writing model
  for clean-up and translation; without one, the words are typed as heard.
  Settings suggests a model for your PC (Whisper base, 57 MB, or Whisper
  small, 181 MB, on a recent PC; Whisper tiny, 31 MB, for very old ones),
  downloads it once with the 2 MB engine for your processor, continues a
  download that was cut off, checks every file against a pinned SHA-256
  before it is used, measures how fast your PC writes, and deletes the files
  on request. The model loads when you start talking and leaves memory after
  5 minutes unused; it uses at most half your processor threads (up to 4).
  Writes 99 languages. File transcription, Ask Mode and commands still use
  Gemini. docs/LOCAL-ENGINE.md explains how it works and was measured.

## [1.20.0] - 2026-12-17

### Added
- **Command line and MCP server** for scripts and AI agents (Settings >
  Scripts and AI agents, off by default). `vocalis listen` records once with
  the pill showing and prints the text instead of typing it; `vocalis
  transcribe FILE` prints a file's transcript. `vocalis mcp` gives AI agents
  such as Claude Code, Claude Desktop and Cursor the tools `dictate_once` and
  `transcribe_file`. Only programs on this PC can use it, with a key that
  changes at every start; web pages cannot, and History and settings are
  never reachable. Settings shows the commands to copy, and
  docs/COMMAND-LINE.md explains them.

### Fixed
- A dictation that reached the maximum recording length was lost: the
  timer's own stop was cancelled before the recording was written. It is
  written and typed now.

## [1.19.0] - 2026-12-17

### Added
- **Agent brief** writing style: when you think out loud to an AI assistant
  (Claude, ChatGPT, Cursor, Copilot), Vocalis writes a clear prompt instead
  of a transcript. The goal comes first, then the context, then your
  requirements as a short list. Every fact, name, file name and command is
  kept, repeats and changes of mind are merged, and nothing is added or
  answered. A short request stays a plain sentence. Choose it as your main
  style, in a Mode (for example for your AI apps), or with "Run again" in
  History. It is written from the whole dictation, so it is not typed while
  you talk.

## [1.18.0] - 2026-12-17

### Added
- **Question marks from your tone** (Settings, off by default): when your
  voice rises at the end, as in "You're coming tomorrow?", a sentence that
  can be a question gets a question mark even without a question word. The
  live transcript has no tone, so Vocalis now hears the end of each phrase
  on your PC (a pitch track, no extra request) and tells the writing model.
  On clean recordings of Windows voices it caught 35 of 40 such questions
  and flagged 1 of 40 statements. Played through a laptop speaker into its
  microphone it caught far fewer, so it stays off by default: in that test
  it added one correct question mark in 20 sentences and no wrong ones.

## [1.17.0] - 2026-12-17

### Added
- **Commands inside dictation** (Settings > Shortcuts, off by default): start
  a dictation with "Vocalis," and the rest is a command, as with the Command
  shortcut: "Vocalis, make this more formal" rewrites the selected text,
  "Vocalis, write a thank-you note" writes one at the cursor. Only the very
  start counts, the match is plain text (no model decides), and a first
  sentence that starts with the name is never typed while you talk. While it
  is on, "Vocalis" is added to the words Gemini listens for, and a near miss
  such as "Vocallus," still counts; real words like "vocals" never do.

## [1.16.0] - 2026-12-17

### Added
- **Ask Mode**: a Mode whose shortcut answers a spoken question instead of
  typing it. Gemini answers with Google Search in a small card near the
  cursor, with up to five sources; **Read aloud** speaks the answer, and
  **Copy** or **Type it** puts it where you need it. Nothing is typed unless
  you choose Type it. Set one up with **Add Ask Mode** on the Modes page; an
  Ask Mode is started only by its own shortcut, never by the window in front.
  Each saved key is tried for Search; when none can search, the answer comes
  without it and the card says so. The question carries the PC's date and
  time, so "what time is it in Tokyo" is right either way.

## [1.15.0] - 2026-12-17

### Added
- **Transcribe a file**: drop an audio or video file on the window, or choose
  one (MP3, M4A, WAV, AAC, OGG, Opus, FLAC, AIFF, MP4, MOV, WebM, MPEG, AVI,
  WMV, 3GP; up to 2 GB). Vocalis uploads it to Gemini with your key, gets the
  transcript with times, and deletes the file from Gemini when it is done. It
  uses your languages and dictionary words, can mark who is speaking, and goes
  on by itself when a long recording needs more than one answer. Copy the
  text, or save it as text (with or without times) or as SRT subtitles. The
  transcript stays on the page until Vocalis closes; it is not added to
  History.

## [1.14.1] - 2026-12-17

### Fixed
- Settings rows with many choices (Write the result in, Bangla address and
  form, English words inside Bangla or Hindi) no longer draw their buttons
  over the row's text. The choices sit beside the text when they fit and
  move under it when they don't, at every window size (#164).

## [1.14.0] - 2026-12-16

### Added
- Pin a dictation in History: pinned ones stay when "Keep history for"
  removes old history, together with their recordings. A new **Pinned**
  filter shows only them.
- History > **Last 30 days**: words per day as a bar chart, words and
  dictations in those days, the busiest day, and the apps you dictate into
  most. Counted on this PC from History.
- Export history as Markdown, JSON (for scripts) or SRT subtitles (one cue per
  dictation, as long as it was spoken).

### Fixed
- A store test failed now and then because it checked a file the store was
  still writing in the background (#155).

## [1.13.0] - 2026-12-16

### Added
- Term packs in Dictionary: ready-made word lists you can switch on. The first
  three are Bangladesh's 64 districts, banks and mobile banking (বিকাশ, নগদ,
  bKash, Nagad …), and government terms (উপজেলা নির্বাহী কর্মকর্তা, প্রজ্ঞাপন
  …). Their words go to Gemini with your own dictionary words, so they are
  spelled the same way every time. Packs live in `term-packs/` and anyone can
  add one with a pull request.
- Import words into the dictionary from a text file (one word per line, or
  separated by commas), and save your dictionary to a text file.

## [1.12.0] - 2026-12-16

### Added
- Bangla writing controls in Settings > Language. **Bangla: address people
  as** keeps আপনি, তুমি or তুই in Bangla text even when you say another
  form. **Bangla: চলিত or সাধু** keeps one form throughout. **English words
  inside Bangla or Hindi** keeps them in English letters (as before), writes
  them in Bangla or Hindi letters (মিটিং), or translates them when there is
  a common word (বাতিল). Each Mode can choose its own, for example আপনি in
  your email app and তুই in a chat app. Nothing changes until you choose.
- Two new output languages: Hinglish (Hindi in Latin letters) and Roman
  Urdu.

## [1.11.0] - 2026-12-16

### Added
- Spoken Bangla numbers are written as digits where a reader expects digits:
  money (পাঁচশো টাকা → ৫০০ টাকা, পাঁচ লাখ পঞ্চাশ হাজার → ৫ লাখ ৫০,০০০), dates
  and years (দুই হাজার চব্বিশ সালে → ২০২৪ সালে), times (বিকেল তিনটায় → বিকেল
  ৩টায়), measurements, counts of ten or more, and phone numbers said digit by
  digit. Small counts and words that are also numbers stay as they are
  (একটা কথা, ঠিক নয়). Choose Bangla digits, English digits or "As said" in
  Settings > Dictation > Numbers in Bangla text. It runs on this PC after
  Gemini's cleanup; the prompt is unchanged.

## [1.10.0] - 2026-12-16

### Added
- Choose how the recording pill looks, in Settings > Recording pill. There
  are five ready-made looks: Classic (as before), Light, Ocean, Compact (small,
  at the top of the screen) and High contrast (large, black and yellow). You
  can also make your own: background, text and wave, and lamp colours, size,
  round or square corners, and bottom or top of the screen. **Show a
  preview** shows the real pill for a few seconds without recording.

## [1.9.1] - 2026-12-16

### Fixed
- Changing a shortcut in Settings works again: the keys you press are
  picked up, and you can try again right away. Holding Dictate also works
  while a Vocalis window is in front.

## [1.9.0] - 2026-12-16

### Added
- Quality Lab has its own page. After a test it shows each dictation: your
  correction beside what every engine wrote, with the differences marked.
  The words show only on that page while Vocalis is open; nothing is saved.
- In History, **Run again** writes a dictation again with another style or,
  with Gemini, another model, and shows it beside the text it has now, with
  the differences marked. It shows the rough cost and asks first. Nothing is
  typed or saved.
- Vocalis speaks Bangla. Choose **App language** in Settings > Language.
  Everything is translated: the main window, first-run setup, the tray menu,
  Fix last, the window of a Mode that asks first, the recording pill, and
  the app's own messages and errors. Dates show in Bangla too. A Bangla font
  comes with the app, so the letters look right on every PC.
- Vocalis checks where the cursor is before it types. If the window in front
  has no text box (the desktop, a file list, a page you can only read), it
  copies the text and says so, instead of typing into nothing or setting off
  the app's shortcuts. It never types a dictation into a password field.
  Settings > Dictation > "Copy when there is nowhere to type" (on by default).
- Optional: Vocalis can send the text around the cursor (up to 300 characters
  before it and 100 after) with a dictation, so the new text continues your
  sentence: no capital letter in the middle of a sentence, names spelled the
  same way. It is never read from a password field, a terminal or a password
  manager. Settings > Dictation > "Use the text around the cursor" (off by
  default).
- Modes replace App styles. A Mode is for some apps or websites (by app file
  or window title) and can set the writing style, your own instructions, the
  language to write in, the Gemini model, typing or pasting, and pressing
  Enter after the text. Your App styles rules become Modes, one per style.
- A Mode can have its own shortcut: hold it to dictate in that Mode in any
  app, for example a translate Mode. A shortcut that starts with your Dictate
  keys (Ctrl + Win + T) works too: press its last key right after them. Its
  last key never reaches the app.
- Ask first, for a Mode: the text shows in a small window before it goes
  in. Change it, then put it in (Ctrl + Enter), copy it, or drop it (Esc).
  History keeps it either way.
- The apps where Vocalis works differently (pastes instead of typing, a
  terminal, a password manager) are now a list anyone can add to by pull
  request: `compat/apps.json`.
- "Doesn't work in this app?" in the Fix-last window and the tray menu opens
  a GitHub issue about the app your last dictation went to, filled in with
  its file name and your Vocalis version. Nothing you said is in it.
- Dictionary suggestions: when you correct a dictation to the same name or
  term twice (in Fix last or History), the Dictionary page suggests adding
  it. Nothing is added without your OK, and "No thanks" means never again.

### Fixed
- Fix last no longer removes one character too many before a dictation
  typed entirely while you talked.

## [1.8.1] - 2026-12-16

### Fixed
- Rarely, text typed while you still held the shortcut turned into Windows
  shortcuts (for example Win+A opening Quick Settings) when the PC was busy.
  Vocalis now reads which keys you hold once, when typing starts.

## [1.8.0] - 2026-12-16

### Added
- Fix last (Alt+Shift+F): a small window next to the cursor with what you
  just dictated. Undo removes it, "As heard" puts back the words before
  tidying, and Edit replaces the text and teaches Vocalis your corrections.
  It only changes the text in the app when it is sure to remove exactly what
  Vocalis typed (same app, nothing typed since). In Notepad, which takes
  pastes, a dictation that went in as one paste is taken back with Ctrl+Z;
  one pasted sentence by sentence can be edited in History but not taken
  back from here.
- Microphone order and test (Settings > Dictation): list your microphones
  in order of preference and Vocalis uses the first one that is connected,
  for a laptop that is sometimes docked or a headset that is sometimes
  charging. "Test microphone" shows the level for a few seconds and says if
  it is too quiet or too loud. A Bluetooth headset microphone gets a short
  warning, because it sounds muffled.
- Quality Lab (Settings): "Test on my history" takes up to 20 dictations
  you corrected in History and runs their recordings through each way of
  writing your words (live words tidied up, listening to the recording,
  live words only). It shows how far each one is from your own corrections,
  how long it takes and how many requests it needs. It asks first, shows the
  rough cost, can be stopped, and keeps no results: they stay on the screen.
- Hands-free can stop by itself when you go quiet: Settings > Dictation >
  "Stop hands-free when I go quiet" (off by default; 3, 5, 10 or 20 seconds).
- "Press once to start, again to stop" in Settings > Shortcuts, for people
  who prefer not to hold keys down.

### Fixed
- If the microphone is unplugged or drops out while you dictate, Vocalis
  carries on with the next one instead of recording silence.
- Start with Windows now starts Vocalis right after you sign in. Windows
  starts the programs in its startup list one at a time, about 30 seconds
  each, so Vocalis could come minutes late; it now uses a sign-in task in
  Task Scheduler (no admin rights needed). A late second start no longer
  opens the window.

## [1.7.0] - 2026-12-15

### Added
- Settings has a Diagnostics section. It checks your API key, the models
  you chose, your microphone and the shortcut hook, and lists how long
  your last 20 dictations took (numbers only, never your words).
- Snippets can hold variables: `{date}` and `{time}` (also in Bangla, with
  a switch on the Snippets page), `{clipboard}` for the text you last
  copied, and `{cursor}` to leave the cursor at that spot after the text
  is typed. They are filled in on your PC; the clipboard text is never
  sent to Gemini.
- Back up and restore (Settings > Privacy). One password-protected file holds
  your settings, dictionary, snippets and corrections, and your history as
  text only if you tick it. Your API key and recordings are never in it.
  Restoring shows what the file holds first, lets you pick what to bring
  back, and keeps what you already have.
- Choose another AI provider for writing in Settings > Writing: any
  OpenAI-compatible server (OpenAI, Groq, OpenRouter, or a model on your
  PC such as Ollama or LM Studio) or Anthropic. It cleans up, formats,
  translates and runs commands with its own key, stored encrypted like
  the Gemini key. Real-time transcription still uses Gemini Live, so a
  Gemini key is still needed. Gemini stays the default.

### Changed
- Clearing history and deleting a dictation ask first, in a dialog that
  matches the app, with Cancel as the default.
- Export asks where to save the history (Markdown or plain text), starts in
  the folder used last time, and offers to show the file in Explorer.

### Fixed
- Quiet or distant speech is written much better. Hum and rumble below
  120 Hz are filtered out and speech is brought up to a steady level before
  it goes to Gemini, so sentence-by-sentence typing also works for a voice
  from across the room.
- Holding the shortcut no longer stops recording when PowerToys Shortcut
  Guide sends its own Win key as Vocalis types.
- The shortcut no longer stops working until Vocalis is restarted.
  Windows can silently drop the keyboard hook, for example after sleep;
  Vocalis now notices and installs it again by itself.

## [1.6.0] - 2026-12-15

### Changed
- Dictations are typed sentence by sentence while you speak, both when
  holding the shortcut and in hands-free mode. Vocalis finds the pauses in
  its own recording and writes each sentence from its audio, so a live
  transcript that stalls no longer holds the typing up.
- A dictation that did not go through shows its message and a Retry
  button in the recording pill, in place of a separate card.

### Fixed
- A sentence Gemini is slow to answer is asked for again after 5 seconds.
- Holding Win no longer stops typing when PowerToys Shortcut Guide or
  another Windows overlay comes to the front.

## [1.5.2] - 2026-12-15

### Fixed
- Text appears sooner after a dictation ends. Since 1.5.1, English
  dictations whose live transcript used Bengali letters were sent to
  Gemini a second time before typing, so longer dictations waited longer.
- Long dictations no longer lose sentences. When Gemini's live
  transcription stops listening for a while or falls behind, Vocalis now
  notices the missed speech and writes the whole dictation from the
  recording.

## [1.5.1] - 2026-12-15

### Fixed
- Vocalis no longer freezes as a dictation starts or ends. The pill used
  to stay on screen in a blank frame and Vocalis had to be ended in Task
  Manager.
- Hold-to-talk no longer turns into hands-free when one key of the
  shortcut lifts for a moment while you press it. Only two taps of the
  whole shortcut turn on hands-free.
- English you speak is typed in English letters. With Bengali first among
  your languages, whole English sentences were sometimes typed in
  Bengali letters.

## [1.5.0] - 2026-12-15

### Added
- Play the recording of a dictation from History and from Recent on
  Overview. The Play button sits next to Edit, Copy and Delete on every
  dictation whose recording is still kept; press it again to stop. The
  recording is decrypted in memory only.
- Recordings can be kept for 90 days (Settings > Privacy > Delete
  recordings after).

### Fixed
- The Check for updates button on About and in Settings is there as soon as
  the page opens. It used to be missing until Vocalis had finished its first
  automatic check, about a minute after starting.

## [1.4.1] - 2026-12-15

### Fixed
- Hold-to-talk no longer turns into hands-free by accident. If you pressed
  Ctrl+Win, let go for a moment and pressed again (a slipped finger), the
  pill kept listening after you let go, so it looked frozen. Hands-free now
  needs two quick taps; a second press that you hold stops when you let go.

## [1.4.0] - 2026-12-10

### Added
- About shows the creator and every contributor with their GitHub profile
  picture, loaded live from GitHub. Select a picture to open that profile.
- About has an Updates section with a Check for updates button.

### Fixed
- Deleting a dictation no longer redraws the page and jumps: the row
  closes and the rows below move up. Other lists stay steady too, a new
  dictation keeps your place in History, and a fix you are typing is no
  longer lost when a dictation arrives.
- The dictionary keeps a word once, whatever its capitals.

## [1.3.0] - 2026-12-10

### Added
- An About page: version and update status, release notes, issue and
  source links, a short privacy summary with a button that opens the data
  folder, and the license and credits.

### Security
- A new install no longer imports data, including an API key, from the
  old Electron version's folder. Vocalis starts with no key until you add
  one in setup or Settings.

## [1.2.0] - 2026-12-10

### Added
- Automatic updates. Vocalis checks for a new version every few hours,
  downloads it in the background and installs it when you are not
  dictating, then starts again in the tray. Every update is signed, and
  Vocalis checks the signature before installing it. Settings > Updates can
  turn this off or check now. The portable version only says when a new
  version is out. Earlier versions have no updater, so install this one by
  hand once; later versions arrive by themselves.

### Changed
- Updated the Windows audio library used by "Mute other sound while I
  dictate" and the random-number library used to create encryption keys.

## [1.1.0] - 2026-12-10

### Added
- Word-by-word typing in hands-free mode: words appear at the cursor while you
  speak, and each sentence is cleaned up in place when you pause
  (Settings > "Type while I speak").
- Several Gemini API keys with automatic round-robin: when a key runs out of
  quota or stops working, the request moves to the next key.
- `Alt + Shift + Z` pastes the last dictation again wherever the cursor is.
- "Mute other sound while I dictate": silences music and videos during a
  recording and restores them afterwards (off by default).
- History > Export saves every dictation as a Markdown file.
- Voice check: tolerant word matching (spelling and script variants, words
  heard as two) and live word highlighting while you read.

### Changed
- English words spoken inside Bangla or Hindi are written in English letters
  (a small focused step fixes the recognizer's spelling before cleanup).
- The voice dictionary no longer pulls similar-sounding words toward your
  dictionary entries.
- Shorter phrase pause (700 ms) so hands-free text arrives sooner.

### Fixed
- Windows 11 Notepad dropped and repeated characters of typed text; Vocalis
  now pastes there.
- Stopping while a phrase was being typed could type the end twice.

## [1.0.0] - 2026-12-10

### Added
- First release of the native Windows app (Rust + Tauri 2): hold-to-talk and
  hands-free dictation into any app, live captions, AI cleanup, command mode,
  100+ languages, personal dictionary, snippets, per-app styles, encrypted
  history with retry, and a signed-ready NSIS installer.

[Unreleased]: https://github.com/vocalis-labs/vocalis/compare/v1.37.0...HEAD
[1.37.0]: https://github.com/vocalis-labs/vocalis/compare/v1.36.0...v1.37.0
[1.36.0]: https://github.com/vocalis-labs/vocalis/compare/v1.35.0...v1.36.0
[1.35.0]: https://github.com/vocalis-labs/vocalis/compare/v1.34.0...v1.35.0
[1.34.0]: https://github.com/vocalis-labs/vocalis/compare/v1.33.0...v1.34.0
[1.33.0]: https://github.com/vocalis-labs/vocalis/compare/v1.32.0...v1.33.0
[1.32.0]: https://github.com/vocalis-labs/vocalis/compare/v1.31.0...v1.32.0
[1.31.0]: https://github.com/vocalis-labs/vocalis/compare/v1.30.0...v1.31.0
[1.30.0]: https://github.com/vocalis-labs/vocalis/compare/v1.29.0...v1.30.0
[1.29.0]: https://github.com/vocalis-labs/vocalis/compare/v1.28.0...v1.29.0
[1.28.0]: https://github.com/vocalis-labs/vocalis/compare/v1.27.0...v1.28.0
[1.27.0]: https://github.com/vocalis-labs/vocalis/compare/v1.26.0...v1.27.0
[1.26.0]: https://github.com/vocalis-labs/vocalis/compare/v1.25.0...v1.26.0
[1.25.0]: https://github.com/vocalis-labs/vocalis/compare/v1.24.0...v1.25.0
[1.24.0]: https://github.com/vocalis-labs/vocalis/compare/v1.23.0...v1.24.0
[1.23.0]: https://github.com/vocalis-labs/vocalis/compare/v1.22.0...v1.23.0
[1.22.0]: https://github.com/vocalis-labs/vocalis/compare/v1.21.0...v1.22.0
[1.21.0]: https://github.com/vocalis-labs/vocalis/compare/v1.20.0...v1.21.0
[1.20.0]: https://github.com/vocalis-labs/vocalis/compare/v1.19.0...v1.20.0
[1.19.0]: https://github.com/vocalis-labs/vocalis/compare/v1.18.0...v1.19.0
[1.18.0]: https://github.com/vocalis-labs/vocalis/compare/v1.17.0...v1.18.0
[1.17.0]: https://github.com/vocalis-labs/vocalis/compare/v1.16.0...v1.17.0
[1.16.0]: https://github.com/vocalis-labs/vocalis/compare/v1.15.0...v1.16.0
[1.15.0]: https://github.com/vocalis-labs/vocalis/compare/v1.14.1...v1.15.0
[1.14.1]: https://github.com/vocalis-labs/vocalis/compare/v1.14.0...v1.14.1
[1.14.0]: https://github.com/vocalis-labs/vocalis/compare/v1.13.0...v1.14.0
[1.13.0]: https://github.com/vocalis-labs/vocalis/compare/v1.12.0...v1.13.0
[1.12.0]: https://github.com/vocalis-labs/vocalis/compare/v1.11.0...v1.12.0
[1.11.0]: https://github.com/vocalis-labs/vocalis/compare/v1.10.0...v1.11.0
[1.10.0]: https://github.com/vocalis-labs/vocalis/compare/v1.9.1...v1.10.0
[1.9.1]: https://github.com/vocalis-labs/vocalis/compare/v1.9.0...v1.9.1
[1.9.0]: https://github.com/vocalis-labs/vocalis/compare/v1.8.1...v1.9.0
[1.8.1]: https://github.com/vocalis-labs/vocalis/compare/v1.8.0...v1.8.1
[1.8.0]: https://github.com/vocalis-labs/vocalis/compare/v1.7.0...v1.8.0
[1.7.0]: https://github.com/vocalis-labs/vocalis/compare/v1.6.0...v1.7.0
[1.6.0]: https://github.com/vocalis-labs/vocalis/compare/v1.5.2...v1.6.0
[1.5.2]: https://github.com/vocalis-labs/vocalis/compare/v1.5.1...v1.5.2
[1.5.1]: https://github.com/vocalis-labs/vocalis/compare/v1.5.0...v1.5.1
[1.5.0]: https://github.com/vocalis-labs/vocalis/compare/v1.4.1...v1.5.0
[1.4.1]: https://github.com/vocalis-labs/vocalis/compare/v1.4.0...v1.4.1
[1.4.0]: https://github.com/vocalis-labs/vocalis/compare/v1.3.0...v1.4.0
[1.3.0]: https://github.com/vocalis-labs/vocalis/compare/v1.2.0...v1.3.0
[1.2.0]: https://github.com/vocalis-labs/vocalis/compare/v1.1.0...v1.2.0
[1.1.0]: https://github.com/vocalis-labs/vocalis/compare/v1.0.0...v1.1.0
[1.0.0]: https://github.com/vocalis-labs/vocalis/releases/tag/v1.0.0

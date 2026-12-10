# Changelog

All notable changes to Vocalis are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/): MAJOR for breaking changes,
MINOR for new features, PATCH for fixes. Versions with a suffix such as
`-beta.1` are pre-releases for testing.

## [Unreleased]

## [1.1.1-beta.2] - 2026-12-10

### Added
- Test versions now say so: a "Beta" badge next to the app name, "Vocalis
  Beta" in the window title, and the full version, such as "1.1.1 Beta 1",
  in the tray tooltip and Settings. Release titles use the same name.
- Automatic updates. Vocalis checks for a new version every few hours,
  downloads it in the background and installs it when you are not
  dictating, then starts again in the tray. Every update is signed, and
  Vocalis checks the signature before installing it. Beta versions update
  to the newest beta or stable release; stable versions stay on stable
  releases. Settings > Updates can turn this off or check now. The portable
  version only says when a new version is out. Versions before this one
  have no updater, so install this one by hand once.

## [1.1.1-beta.1] - 2026-12-10

### Changed
- Updated the Windows audio library used by "Mute other sound while I
  dictate" and the random-number library used to create encryption keys.
  Nothing looks different; this beta checks that both work on more PCs.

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

[Unreleased]: https://github.com/vocalis-labs/vocalis/compare/v1.1.1-beta.2...HEAD
[1.1.1-beta.2]: https://github.com/vocalis-labs/vocalis/compare/v1.1.1-beta.1...v1.1.1-beta.2
[1.1.1-beta.1]: https://github.com/vocalis-labs/vocalis/compare/v1.1.0...v1.1.1-beta.1
[1.1.0]: https://github.com/vocalis-labs/vocalis/compare/v1.0.0...v1.1.0
[1.0.0]: https://github.com/vocalis-labs/vocalis/releases/tag/v1.0.0

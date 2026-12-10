# Security Policy

## Supported versions

Only the latest release receives security fixes. Please update before
reporting a problem.

## Reporting a vulnerability

**Please do not open a public issue for security problems.**

Report them privately through GitHub:
[Report a vulnerability](https://github.com/vocalis-labs/vocalis/security/advisories/new).

Please include:

- what an attacker could do, and under which conditions;
- steps to reproduce, or a proof of concept;
- the Vocalis version and Windows version.

We aim to reply within 7 days, and to release a fix within 30 days for
confirmed problems. We will credit you in the release notes unless you prefer
not to be named.

## What Vocalis protects

- **API keys, settings, history and recordings** are stored only on the user's
  PC, encrypted with Windows DPAPI for the current Windows account.
- **Network access** goes only to Google's Gemini API
  (`generativelanguage.googleapis.com`). There is no Vocalis server, no
  telemetry and no automatic upload.
- **The app's web pages** run with a strict Content Security Policy and may
  only call Vocalis's own commands. They have no file system, shell, HTTP or
  window access of their own.
- **Typed text** is sent only to the window that had focus when recording
  started; if focus moves, Vocalis stops typing.

Problems with any of these are in scope. Problems inside Google's API, Windows
itself, or WebView2 should be reported to those vendors.

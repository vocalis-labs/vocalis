# Security Policy

We take the security of Vocalis and its users seriously. This policy
follows the principles of coordinated vulnerability disclosure in
[ISO/IEC 29147](https://www.iso.org/standard/72311.html) (disclosure) and
[ISO/IEC 30111](https://www.iso.org/standard/69725.html) (handling).

## Supported versions

| Version | Security fixes |
|---|---|
| Latest stable release | Yes |
| Latest beta (pre-release) | Yes, in the next beta |
| Older releases | No, please update |

## Reporting a vulnerability

**Please do not open a public issue, discussion or pull request for a
security problem.**

Report it privately through GitHub:
**[Report a vulnerability](https://github.com/vocalis-labs/vocalis/security/advisories/new)**.
Only the [security team](GOVERNANCE.md#teams) can see the report.

Please include:

- the kind of problem and what an attacker could do with it;
- the conditions needed (version, settings, Windows version);
- steps to reproduce, or a proof of concept;
- if you have one, a suggested fix or a CVSS score.

Reports in any language are welcome; English is answered fastest.

## What happens next

| Step | Target time |
|---|---|
| We confirm we received your report | 7 days |
| We confirm or reject the problem and rate it with [CVSS v4.0](https://www.first.org/cvss/v4-0/) | 14 days |
| Fix released: critical | 7 days after confirmation |
| Fix released: high | 30 days |
| Fix released: medium and low | 90 days |

We keep you informed along the way. When the fix is released we publish a
GitHub Security Advisory, request a **CVE** for confirmed vulnerabilities,
and credit you, unless you prefer to stay anonymous.

**Disclosure deadline.** We ask you not to share details before the fix is
released, or for at most **90 days** from your report, whichever comes
first. If we need more time we will explain why and agree on a new date
with you.

## Safe harbour

We will not take legal action against, or ask anyone else to take action
against, people who research and report in good faith under this policy:
who avoid privacy violations, data destruction and service disruption,
test only against their own installation and their own API keys, and give
us reasonable time to fix the problem before disclosure.

## What Vocalis protects

- **API keys, settings, history and recordings** are stored only on the
  user's PC, encrypted with Windows DPAPI for the current Windows account.
- **Network access** goes only to Google's Gemini API
  (`generativelanguage.googleapis.com`). There is no Vocalis server, no
  telemetry and no automatic upload.
- **The app's web pages** run with a strict Content Security Policy and may
  only call Vocalis's own commands. They have no file system, shell, HTTP or
  window access of their own.
- **Typed text** goes only to the window that had focus when recording
  started; if focus moves, Vocalis stops typing.

## In and out of scope

In scope: anything that defeats the protections above, such as reading
another user's data, leaking keys or transcripts, running code through the
app's pages, typing into the wrong window, or tampering with releases.

Out of scope: problems in Google's API, Windows, or WebView2 themselves
(please report those to the vendor), attacks that need an already
compromised Windows account or administrator rights, social engineering,
and denial of service against your own PC.

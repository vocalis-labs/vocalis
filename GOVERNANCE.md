# Governance

This document explains who makes decisions in Vocalis and how. It follows
the role-based, consensus-seeking model used by many international
open-source projects, such as those of the Apache Software Foundation.

## Roles

| Role | Who | Can |
|---|---|---|
| **User** | Anyone who uses Vocalis | Report bugs, request features, help others |
| **Contributor** | Anyone who has had an issue, review or pull request accepted | Everything a user can, plus propose changes |
| **Triager** | Contributors invited to help sort issues | Label, close duplicates, ask for details |
| **Maintainer** | Members of [@vocalis-labs/maintainers](https://github.com/orgs/vocalis-labs/teams/maintainers) | Review and merge pull requests, publish releases, enforce the Code of Conduct |

Maintainers are listed in [.github/CODEOWNERS](.github/CODEOWNERS).

## How decisions are made

- **Everyday changes** (bug fixes, small features, documentation) are decided
  in the pull request: one maintainer's approval and passing checks are
  enough.
- **Significant changes** (new major features, new dependencies with a large
  footprint, changes to privacy, security or data storage, or anything that
  needs a MAJOR version) start as an issue labelled `proposal`. They follow
  **lazy consensus**: if no maintainer objects within **7 days**, the
  proposal is accepted. An objection must give a reason and, where possible,
  an alternative.
- **When consensus fails**, maintainers vote; a simple majority decides, and
  the reasons are written in the issue.
- Decisions are made in public, in issues and pull requests, except for
  security reports and Code of Conduct matters, which stay private.

## Becoming a maintainer

Contributors who have made sustained, high-quality contributions (code,
reviews, documentation or support) over at least three months, and who
follow the Code of Conduct, may be nominated by any maintainer. They become
maintainers if no maintainer objects within 7 days.

Maintainers who are inactive for 12 months, or who ask to step down, become
**emeritus maintainers**: they are thanked in the project and can return by
asking.

## Releases

Maintainers decide when to publish betas and stable releases, following
the release process in [CONTRIBUTING.md](CONTRIBUTING.md#versions-and-releases).

## Changing this document

Changes to governance are significant changes: they need a pull request and
follow the lazy-consensus rule above.

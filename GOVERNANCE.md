# Governance

This document explains who makes decisions in Vocalis and how. It follows
the role-based, consensus-seeking model used by many international
open-source projects, such as those of the Apache Software Foundation.

## Roles

| Role | Who | Can |
|---|---|---|
| **User** | Anyone who uses Vocalis | Report bugs, request features, help others |
| **Contributor** | Anyone who has had an issue, review or pull request accepted | Everything a user can, plus propose changes |
| **Triager** | Members of `@vocalis-labs/triagers`: contributors invited to help sort issues | Label, close duplicates, ask for details |
| **Maintainer** | Members of `@vocalis-labs/maintainers` | Review and merge pull requests, publish releases, enforce the Code of Conduct |

## Teams

Each role is a team in the [vocalis-labs](https://github.com/vocalis-labs)
organization. Two smaller teams sit under the maintainers, for work that needs
extra care:

| Team | Access | Responsible for |
|---|---|---|
| `@vocalis-labs/maintainers` | Maintain | Reviewing and merging pull requests; the default reviewers in [CODEOWNERS](.github/CODEOWNERS) |
| `@vocalis-labs/security` | Maintain, plus the organization's security manager role | Private vulnerability reports, security advisories and alerts, and reviews of encrypted storage and app permissions |
| `@vocalis-labs/release` | Maintain | Releases, the updater signing key, and reviews of the release workflow and version tools |
| `@vocalis-labs/triagers` | Triage | Labelling issues, closing duplicates and asking for missing details |

[CODEOWNERS](.github/CODEOWNERS) decides which team is asked to review each
file. Team membership changes follow the rules for becoming a maintainer
below; triagers are invited by any maintainer.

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

Maintainers decide when a version is ready to publish (Vocalis has stable
releases only), following
the release process in [CONTRIBUTING.md](CONTRIBUTING.md#versions-and-releases).

## Changing this document

Changes to governance are significant changes: they need a pull request and
follow the lazy-consensus rule above.

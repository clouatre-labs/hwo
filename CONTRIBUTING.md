# Contributing

## Prerequisites

- Install `git`, [`gh`](https://cli.github.com/), and GPG commit signing, with an SSH key registered on GitHub.
- Verify authentication: `ssh -T git@github.com && gh auth status`.

## Commits

Follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat`, `fix`, `docs`, `refactor`, `ci`, `chore`, `test`), GPG-signed with a [DCO](https://developercertificate.org/) sign-off:

```bash
git commit -S --signoff -m "feat(scope): short description"
```

Include REUSE SPDX headers (`SPDX-License-Identifier` and `SPDX-FileCopyrightText`) on new source files.

## Branches & Pull Requests

- Branch from `origin/main` with one logical change per PR:

```bash
git fetch -p
git checkout -b feat/short-description origin/main
```

- Open a PR against `main`, complete the PR template, and address feedback with follow-up commits.
- Required checks on `main`: `DCO` (org) and `CI Result` (aggregates `lint-commits`, golden `security-lint` including REUSE, and project jobs).
- PRs squash-merge only; source branches are deleted automatically after merge.

## Policies

[AI_POLICY.md](AI_POLICY.md) · [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) · [SECURITY.md](SECURITY.md) · [docs/REPO-STANDARDS.md](docs/REPO-STANDARDS.md)

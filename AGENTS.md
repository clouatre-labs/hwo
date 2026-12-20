# AGENTS.md

## Project overview

<!-- One paragraph: what this repo does, who uses it, primary language/framework. -->

## Stack & Commands

```bash
# build:  <fill in>
# test:   <fill in>
# lint:   actionlint && zizmor --min-severity medium .github/workflows && bunx markdownlint-cli2 '**/*.md' && uvx reuse lint
# format: <fill in>
```

## Standards

- GPG sign and DCO sign-off every commit: `git commit -S --signoff -m "type(scope): subject"`.
- Branch from `origin/main`, squash-merge via PR after `CI Result` and `DCO` pass.
- Treat all repositories as public: no secrets, API keys, credentials, or PII.
- Add REUSE SPDX headers (`SPDX-License-Identifier`, `SPDX-FileCopyrightText`) to new source files.
- Pin all GitHub Actions and reusable workflows to full commit SHAs; validate with `actionlint` and `zizmor --min-severity medium`.
- Runner policy: private repos run every job on `oci-arm` only; public repos use `ubuntu-26.04-arm` only.
- Add new check jobs to `CI Result`'s `needs` in `.github/workflows/ci.yml`.
- Verify APIs and versions against installed packages or live docs before citing them.

## Testing

- One happy path and one edge case per behavior; AAA pattern (Arrange, Act, Assert).

## Labels and Milestones

- Prefer Conventional Commits labels (`feat`, `fix`, `docs`, `chore`, `refactor`, `ci`, `test`, `perf`) plus domain (`dependencies`, `security`) and meta labels (`good first issue`, `help wanted`, `duplicate`, `invalid`, `question`, `wontfix`).
- Theme-based milestones with due dates; close a milestone with its last issue and move carry-over to the current quarter.

## Do not

- Add dependencies without justification in the PR description.
- Implement features or modify files outside the assigned issue scope.

## Read before editing

- `CONTRIBUTING.md`: commits, branches, PR flow.
- `docs/REPO-STANDARDS.md`: repo-specific artifacts and post-clone checklist; shared baseline in `clouatre-labs/.github`.

# AGENTS.md

## Project overview

hwo is a single Rust binary (crate `hwo`, no lib) that coding agents (the coder skill) call to run sessions on git worktrees, write and validate JSON handoffs, and call Clef decision gates on Cloudflare Workers AI. No async, no daemon, no database. `docs/SPEC.md` owns the design and frozen conventions; its §6 maps `src/`. Gate logic lives in `src/gates/`, one file per gate plus shared plumbing in `mod.rs`.

## Stack & Commands

Toolchain: `rust-toolchain.toml`. Dependencies: `Cargo.toml`, with rationale and rejected crates in SPEC §6.

```sh
# build:  cargo build --release
# test:   cargo test   (live Clef tests: cargo test -- --ignored, needs CLOUDFLARE_* credentials)
# lint:   cargo clippy --all-targets --profile ci -- -D warnings && cargo fmt --check && cargo deny check advisories licenses
# lint:   actionlint && zizmor --min-severity medium .github/workflows && bunx markdownlint-cli2 '**/*.md' && uvx --with charset-normalizer reuse lint
# format: cargo fmt
# run:    cargo run -- session list   (or handoff / gate / judge)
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

## CLI conventions (SPEC §3)

- stdout: exactly one compact JSON object per command; errors: one `{"error", "hint"}` object on stderr, built through `Outcome` in `src/main.rs`.
- Exit codes: 0 ok, 1 decision or refusal, 2 invalid input (clap usage errors included), 3 environment unavailable.
- Every `--help` ends with one runnable example.
- Dependencies: update the SPEC §6 table before adding a crate.

## Testing

- One happy path and one edge case per behavior; AAA pattern (Arrange, Act, Assert).
- Unit tests on pure functions (gate logic has no network); CLI behavior in `tests/` with `assert_cmd`.

## Labels and Milestones

- Label each issue and PR with its Conventional Commits type (`feat`, `fix`, `docs`, ...) plus any domain label; `gh label list` shows the set.
- One milestone per release (`vX.Y.Z`); close it with its last issue.

## Releases

- `.github/workflows/release.yml` owns the pipeline: a `vX.Y.Z` tag publishes to crates.io (trusted publishing from the `release` Environment), GitHub Releases (with SLSA provenance) and Homebrew (`clouatre-labs/homebrew-tap`).
- Bump `Cargo.toml` in a PR and merge before tagging; the tag must match it, and release tags are immutable.

## Do not

- Add dependencies without justification in the PR description.
- Implement features or modify files outside the assigned issue scope.

## Read before editing

- `CONTRIBUTING.md`: commits, branches, PR flow.
- `docs/SPEC.md`: commands, storage, exit codes, dependencies.
- `docs/REPO-STANDARDS.md`: repo-specific artifacts and post-clone checklist; shared baseline in `clouatre-labs/.github`.

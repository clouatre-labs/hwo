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

- Treat all repositories as public: no secrets, API keys, credentials, or PII.
- Pin all GitHub Actions and reusable workflows to full commit SHAs; validate with `actionlint` and `zizmor --min-severity medium`.
- Runners: `ubuntu-26.04-arm` (public repo; `oci-arm` if private), except the macOS release build on `macos-26`.
- Add new check jobs to `CI Result`'s `needs` in `.github/workflows/ci.yml`.
- Verify APIs and versions against installed packages or live docs before citing them.
- Changing a gate's output surface: update the coder-skill consumer (`clouatre-labs/agentic-coder-skill`) in the same cycle and label breaking output changes `breaking-change`.

## CLI conventions

- SPEC §3 owns stdout, stderr and exit codes; build every result through `Outcome` in `src/main.rs`.
- Every `--help` ends with one runnable example; `tests/cli.rs` runs each one.

## Testing

- One happy path and one edge case per behavior; AAA pattern (Arrange, Act, Assert).
- Unit tests on pure functions (gate logic has no network); CLI behavior in `tests/` with `assert_cmd`.

## Labels and Milestones

- Label each issue and PR with its Conventional Commits type (`feat`, `fix`, `docs`, ...) plus any domain label; `gh label list` shows the set.
- One milestone per release (`vX.Y.Z`); close it with its last issue.

## Releases

- `.github/workflows/release.yml` owns the pipeline: a `vX.Y.Z` tag builds the binaries, creates the GitHub Release (with SLSA provenance), publishes to crates.io (trusted publishing from the `release` Environment), then updates Homebrew (`clouatre-labs/homebrew-tap`). Built artifacts stay in the runner temp dir, outside the checkout, because `cargo publish` rejects untracked files.
- Bump `Cargo.toml` in a PR and merge before tagging; the tag must match it, and release tags are immutable.

## Do not

- Add a dependency without justifying it in the PR description and adding it to the SPEC §6 table.
- Implement features or modify files outside the assigned issue scope.

## Read before editing

- `CONTRIBUTING.md`: commits, branches, PR flow.
- `docs/SPEC.md`: commands, storage, exit codes, dependencies.
- `docs/REPO-STANDARDS.md`: repo-specific artifacts and post-clone checklist; shared baseline in `clouatre-labs/.github`.

## Issues and pull requests

Before writing an issue or PR body, run `gh repo view --json issueTemplates,pullRequestTemplates` and fill in every heading of the matching template. Templates are inherited from [clouatre-labs/.github](https://github.com/clouatre-labs/.github), so this repo has no copies.

# PR Review Instructions

## Grounding rules

- Only flag issues you can cite directly from the diff. If you cannot point to a specific line,
  do not raise the comment.
- If you are unsure whether something is a bug or intentional, say so explicitly rather than
  asserting it is wrong.
- Do not apply general knowledge about a language or framework if the diff does not contain
  evidence of a violation. If project conventions are documented in `AGENTS.md`, cite that
  file when referencing a rule.

## Scope

Review only what the PR changes. Do not flag issues in files the PR does not touch.

## Workflow files (.github/workflows/)

- Flag `${{ expression }}` interpolation directly inside `run:` scripts as an injection risk;
  inputs should be passed via `env:` blocks.
- Verify action pins use commit SHAs, not mutable tags.
- Check that `permissions:` blocks are present and minimal.

## Source code

- Every command emits exactly one compact JSON object on stdout, or one `{"error", "hint"}` object on
  stderr, with exit codes 0/1/2/3 per `docs/SPEC.md` §3; flag any other `println!`/`eprintln!` output.
- Gate logic stays pure (`questions`, `decide`, and `propose` in premise and plan) and is tested without network.
- Flag dependencies outside the `docs/SPEC.md` §6 table.
- Flag `CLOUDFLARE_API_TOKEN` or account ids that could reach an error string unredacted.
- Do not flag `.unwrap()` in test code; it is acceptable there.
- Do not comment on style that `cargo fmt` or `cargo clippy` would catch; CI enforces both.

## General

- One comment per distinct issue; do not duplicate findings across multiple inline comments.
- Prefer a suggestion block over describing the problem when the fix is unambiguous.
- If you have no findings, say so. Do not invent issues to appear thorough.

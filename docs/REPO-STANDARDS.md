# Repository Standards

Org-wide methodology (runner policy, branch protection, golden workflows)
lives in the shared baseline:
[clouatre-labs/.github/docs/REPO-STANDARDS.md](https://github.com/clouatre-labs/.github/blob/main/docs/REPO-STANDARDS.md).
This file lists only this repo's specific artifacts, decisions, and checklist.

## Artifacts

| Artifact | Purpose | Source |
|---|---|---|
| `.github/workflows/ci.yml` | Required check `CI Result`; calls golden `lint-commits` and `security-lint`; add language jobs here and to `ci-result`'s `needs` | golden callers |
| `.github/workflows/release.yml` | Release pipeline on `vX.Y.Z` tags (`AGENTS.md`, Releases) | repo |
| `.github/workflows/build-and-attest.yml` | Reusable build and provenance, called by `release.yml` (SLSA Build Level 3) | repo |
| `deny.toml`, `rust-toolchain.toml` | cargo-deny policy (run by golden `security-lint`); pinned Rust toolchain | repo |
| `.github/actionlint.yaml` | Declares `oci-arm` to `actionlint` | repo |
| `.github/CODEOWNERS` | `@clouatre-labs/maintainers` on all paths; `@clouatre-labs/security-reviewers` on `.github/workflows/` | org standard |
| `.github/instructions/pr-review.md` | PR review instructions for AI reviewers | repo |
| `REUSE.toml`, `LICENSES/Apache-2.0.txt` | REUSE licensing; new source files carry SPDX headers | repo |
| `.github/renovate.json` | Extends org preset `local>clouatre-labs/.github//default`; no root `renovate.json` | org preset |
| `.github/zizmor.yml` | Targeted suppressions (`ref-version-mismatch`, `stale-action-refs` on `ci.yml`) | repo |
| `.commitlintrc.yml`, `.markdownlint.jsonc` | Commitlint and markdownlint rules read by golden workflows | repo |

## Post-Clone Checklist

1. Private repo: add it to the `oci-arm-private` runner group. Public repo: no runner edits needed.
2. Fill in `README.md`, `AGENTS.md`, and `.github/instructions/pr-review.md`.
3. Add language build, test, and lint jobs to `.github/workflows/ci.yml` and include them in `ci-result`'s `needs`.
4. Verify locally: `actionlint && uvx --with charset-normalizer reuse lint`.

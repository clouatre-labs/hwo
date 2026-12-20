<h1 align="center">hwo</h1>

<p align="center">
  <a href="https://crates.io/crates/hwo"><img alt="crates.io" src="https://img.shields.io/crates/v/hwo.svg?style=for-the-badge" height="28"></a>
  <a href="https://github.com/clouatre-labs/hwo/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/clouatre-labs/hwo/ci.yml?branch=main&style=for-the-badge&label=CI" height="28"></a>
  <a href="https://github.com/clouatre-labs/hwo/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/clouatre-labs/hwo?style=for-the-badge" height="28"></a>
  <a href="LICENSES/Apache-2.0.txt"><img alt="License" src="https://img.shields.io/badge/License-Apache--2.0-blue.svg?style=for-the-badge" height="28"></a>
  <a href="https://conventionalcommits.org"><img alt="Conventional Commits" src="https://img.shields.io/badge/Conventional%20Commits-1.0.0-yellow.svg?style=for-the-badge" height="28"></a>
  <a href="https://github.com/DavidAnson/markdownlint"><img alt="Markdown Lint" src="https://img.shields.io/badge/Markdown-Lint-lightgrey.svg?style=for-the-badge&logo=markdown" height="28"></a>
</p>

**Deterministic CLI for coding-agent pipelines.** Agent sessions on git worktrees, JSON handoffs between agents, and Clef decision gates.

Agents pass flags and file paths; hwo builds model questions from fixed templates and applies gate rules in tested code. Powered by [Cloudflare's Clef decision model](https://developers.cloudflare.com/workers-ai/models/clef/) via Workers AI. The full design lives in [docs/SPEC.md](docs/SPEC.md).

## Install

From [crates.io](https://crates.io/crates/hwo) (requires a stable Rust toolchain) or Homebrew:

```sh
cargo install hwo
brew install clouatre-labs/tap/hwo
```

Releases are tag-driven: bump `Cargo.toml` in a PR, then `git tag -s vX.Y.Z` on `main`; the release workflow publishes to crates.io via trusted publishing, creates the GitHub Release, and updates the Homebrew formula.

## Commands

Every `--help` ends with one runnable example. Session ids are Unix seconds; commands that take one infer it when the cwd is inside `.worktrees/<id>`.

### session

```sh
hwo session new --base main --issue 3        # {"session","worktree","branch","dir","issues"}
hwo session resume 1766170000                # reattach worktree and branch as-is
hwo session list                             # {"sessions":[{"session","worktree","branch","phase","pr_url"}]}
hwo session clean 1766170000 --purge         # {"session","worktree_removed","branch_removed","purged"}
```

### handoff

Stages: `progress`, `scout`, `guard`, `plan`, `build`, `check`.

```sh
hwo handoff write plan --session 1766100000 < plan.json   # {"path","stage"}
hwo handoff check plan --session 1766100000               # validate a file an agent wrote
hwo handoff schema scout                                  # JSON Schema 2020-12 for delegate prompts
```

### gate

Each gate prints `{"gate","decision","proposal","answers","fallback","disagreement"}` plus gate-specific fields, and appends one line to the decision log.

```sh
hwo gate tier --proposed medium --files 3 --lines 40 --issue 7   # tier: confirm, promote, demote, hold, escalate
hwo gate premise --session 1766100000                            # premise: proceed, soften, stop
hwo gate plan --issue 10                                         # plan_completeness: proceed, rework
hwo gate visual                                                  # visual: pass, defect (reads plan.visual[] and shot-<name>.png)
hwo gate citation --claims claims.json                           # citation: pass, pass_with_notes, fail
```

### judge

Raw Clef passthrough; prints `{"answers","model","usage","normalized"}` or `{"fallback":true,"error"}`.

```sh
echo '{"state":{"diff":"+1 line"},"questions":{"is_bug":{"type":"noul","instructions":"Is this a defect?"}}}' | hwo judge -
```

## Agent Contract

Every command prints one compact JSON object on stdout. Errors print one `{"error", "hint"}` object on stderr; the hint names the corrected command or field.

| Exit | Meaning |
|---|---|
| 0 | ok / proceed |
| 1 | decision or refusal (gate stop, rework, defect, citation fail; `session clean` refused) |
| 2 | invalid input (bad flags, unknown session or model, missing or invalid handoff, malformed `judge` body) |
| 3 | environment unavailable (`git` or `gh`; for `judge`, credentials or model) |

Gates never exit 3 for model problems: without credentials or on a failed call they apply their fallback rule and report `"fallback": true`.

## Configuration

| Variable | Use |
|---|---|
| `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID` | Workers AI credentials for `gate` and `judge`; both required, never logged |
| `HWO_MODEL` | Default model: `clef`, `clef-2` (default) or `clef-flash`; `--model` on `judge` and every gate overrides it |
| `HWO_LOG_DIR` | Decision log directory; default `${XDG_STATE_HOME:-~/.local/state}/hwo`, one `<host>.jsonl` per machine |

## Development

```bash
cargo clippy --all-targets --profile ci -- -D warnings
cargo test
cargo deny check advisories licenses
```

See [CONTRIBUTING.md](CONTRIBUTING.md): Conventional Commits, GPG signature, DCO sign-off, and REUSE SPDX headers on new source files.

## Repository Standards

Issue templates, PR template, labels, and squash-only merge settings are inherited from `clouatre-labs/.github`. See [docs/REPO-STANDARDS.md](docs/REPO-STANDARDS.md) for the artifact map, and the [shared baseline](https://github.com/clouatre-labs/.github/blob/main/docs/REPO-STANDARDS.md) for runner policy and golden workflow pins.

## License

[Apache-2.0](LICENSE)

# hwo

Deterministic CLI for coding-agent pipelines: agent sessions on git worktrees, JSON handoffs between agents, and Clef decision gates. Agents pass flags and file paths; hwo builds model questions from fixed templates and applies gate rules in tested code. Design: [`docs/SPEC.md`](docs/SPEC.md).

Status: scaffold. The commands below are stubs until v0.1.0.

## Install

```bash
brew install clouatre-labs/tap/hwo
# or
cargo install hwo
```

## Usage

```bash
hwo session new --issue 3                                 # worktree + session dir
hwo handoff check plan                                    # validate a handoff file
hwo gate tier --proposed simple --files 2 --lines 40      # Clef decision gate
hwo gate premise                                          # validate the scout premise verdict
hwo gate plan --issue 3                                   # plan external facts vs issue
hwo gate visual                                           # layout check of each shot-<name>.png
hwo gate citation --claims claims.json                    # confirm or soften CHECK's citations
hwo judge question.json                                   # raw Clef passthrough
```

Every command prints one compact JSON object on stdout. Errors print one `{"error", "hint"}` object on stderr.

| Exit | Meaning |
|---|---|
| 0 | ok / proceed |
| 1 | decision or refusal (gate stop, rework, defect, citation fail; refused clean) |
| 2 | invalid input (bad flags, unknown session, missing or invalid handoff) |
| 3 | environment unavailable (`git` or `gh`; for `judge`, credentials or model) |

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

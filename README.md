<h1 align="center">hwo</h1>

<p align="center">
  <a href="https://crates.io/crates/hwo"><img alt="crates.io" src="https://img.shields.io/crates/v/hwo.svg?style=for-the-badge" height="28"></a>
  <a href="LICENSES/Apache-2.0.txt"><img alt="License" src="https://img.shields.io/badge/License-Apache--2.0-blue.svg?style=for-the-badge" height="28"></a>
  <a href="https://api.reuse.software/info/github.com/clouatre-labs/hwo"><img alt="REUSE" src="https://img.shields.io/reuse/compliance/github.com/clouatre-labs/hwo?style=for-the-badge" height="28"></a>
  <a href="https://conventionalcommits.org"><img alt="Conventional Commits" src="https://img.shields.io/badge/Conventional%20Commits-1.0.0-yellow.svg?style=for-the-badge" height="28"></a>
  <a href="https://github.com/DavidAnson/markdownlint"><img alt="Markdown Lint" src="https://img.shields.io/badge/Markdown-Lint-lightgrey.svg?style=for-the-badge&logo=markdown" height="28"></a>
</p>

**Deterministic CLI for coding-agent pipelines.** Agent sessions on git worktrees, JSON handoffs between agents, and [Clef](https://developers.cloudflare.com/workers-ai/models/clef/) decision gates on Cloudflare Workers AI.

Agents pass flags and file paths; hwo builds model questions from fixed templates and applies gate rules in tested code. Design, commands, storage and exit codes: [docs/SPEC.md](docs/SPEC.md).

## Install

```sh
brew install clouatre-labs/tap/hwo   # Homebrew (macOS, Linux)
cargo install hwo                    # crates.io, builds from source
cargo binstall hwo                   # prebuilt binary via cargo-binstall
```

Prebuilt binaries with SHA-256 checksums and SLSA build provenance are on [GitHub Releases](https://github.com/clouatre-labs/hwo/releases).

## Example

An agent starts a session, writes a handoff, gets told exactly what to fix, and asks a gate (output trimmed to the fields an agent reads):

```console
$ hwo session new --task "Add a --json flag to list"
{"session":"1797772869","worktree":"~/app/.worktrees/1797772869","branch":"feat/session-1797772869","dir":"~/app/.git/hwo/1797772869","issues":[]}

$ cd ~/app/.worktrees/1797772869
$ echo '{"summary":"Add --json","files_changed":["src/list.rs"]}' | hwo handoff write build
{"error":"invalid","hint":"test_results: missing; fix it and rerun `hwo handoff write build --session 1797772869`"}   # exit 2

$ hwo gate tier --proposed simple --files 1 --lines 20
{"gate":"tier","decision":"confirm","tier":"simple","proposal":"simple","fallback":false,"disagreement":false,...}   # exit 0
```

Run it inside a git repository whose `origin` has a `main` branch; inside `.worktrees/<id>` the session id is inferred. `hwo <command> --help` lists every flag and ends with a runnable example; `hwo handoff schema <stage>` prints each handoff's JSON Schema.

## Agent Contract

- **stdout:** exactly one JSON object per command.
- **Errors:** one `{"error","hint"}` object on stderr; the hint names the fix and the command to rerun.
- **Exit codes:** `0` ok, `1` decision or refusal (read `decision`), `2` invalid input, `3` environment unavailable.
- **Loop:** fix what the hint names and rerun until exit `0`; a gate's `decision` is final, with a fallback rule when Clef is unreachable.

Details: [SPEC §3](docs/SPEC.md#3-llm-facing-conventions).

## Configuration

| Variable | Use |
|---|---|
| `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID` | Workers AI credentials for `gate` and `judge`; without them gates apply their fallback rule |
| `HWO_MODEL` | Default Clef model; `--model` overrides it (values in `--help`) |
| `HWO_LOG_DIR` | Decision log directory ([SPEC §4](docs/SPEC.md#4-storage-zero-config-no-locks)) |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and, for coding agents, [AGENTS.md](AGENTS.md).

## License

[Apache-2.0](LICENSE)

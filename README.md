<h1 align="center">hwo</h1>

<p align="center">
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

## Usage

Run inside a git repository whose `origin` has a `main` branch. Every command prints one JSON object on stdout; inside `.worktrees/<id>` the session id is inferred.

```sh
cd "$(hwo session new --task 'Add a --json flag to list' | jq -r .worktree)"   # new worktree, branch and session dir
hwo handoff schema plan                               # JSON Schema a delegate's plan must follow
hwo gate tier --proposed medium --files 3 --lines 40  # Clef confirms or changes the tier
hwo session list
```

Every `hwo <command> --help` lists its flags and ends with a runnable example; `hwo handoff schema <stage>` prints each handoff schema.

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

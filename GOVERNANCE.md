# Governance

hwo is developed by a single maintainer.

## Roles and responsibilities

- **Project owner**: the owner of the `clouatre-labs` GitHub organization; owns the roadmap, merges and releases, holds final decision authority, and manages repository access. `CODEOWNERS` requires owner review on all paths and `security-reviewers` review on `.github/workflows/`.
- **Contributors**: open issues and pull requests; PRs squash-merge after the `CI Result` and `DCO` checks pass (see [CONTRIBUTING.md](CONTRIBUTING.md)).

## Decision making

Design authority rests with [docs/SPEC.md](docs/SPEC.md); conflicting proposals resolve in its favor. Substantive changes go through issues and PRs; releases follow Conventional Commits types.

## Access continuity

The Apache-2.0 license permits any fork to continue independently. Release tags are immutable, so a handoff (GitHub org transfer or fork) preserves the release and distribution chain. Owner access consists of GitHub org ownership and crates.io trusted publishing; both follow the GitHub and crates.io account-recovery processes.

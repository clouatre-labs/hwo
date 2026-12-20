# {{REPO_NAME}}

Code repository template for software and tooling projects under `clouatre-labs`: golden CI and security workflows, REUSE compliance, Renovate, and AI agent scaffolding. Works out of the box for both public (`ubuntu-26.04-arm`) and private (`oci-arm`) repositories.

## Quickstart

1. Click **Use this template** > **Create a new repository**, then clone locally.
2. **Private repos only**: add the repository to the `oci-arm-private` runner group (CI automatically selects `oci-arm` and never bills hosted minutes).
3. Create the repo ruleset requiring `CI Result` (command in the [shared baseline](https://github.com/clouatre-labs/.github/blob/main/docs/REPO-STANDARDS.md#branch-protection)).
4. Replace `{{REPO_NAME}}` in this README, fill in `AGENTS.md`, and add language jobs to `.github/workflows/ci.yml` under `ci-result`'s `needs`.
5. Start contributing (see [CONTRIBUTING.md](CONTRIBUTING.md)): Conventional Commits, GPG signature, DCO sign-off, and REUSE SPDX headers on new source files.

## Repository Standards

Issue templates, PR template, labels, and squash-only merge settings are inherited from `clouatre-labs/.github`. See [docs/REPO-STANDARDS.md](docs/REPO-STANDARDS.md) for the artifact map and post-clone checklist, and the [shared baseline](https://github.com/clouatre-labs/.github/blob/main/docs/REPO-STANDARDS.md) for runner policy and golden workflow pins.

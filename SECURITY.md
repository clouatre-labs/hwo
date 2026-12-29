# Security policy

## Reporting a vulnerability

Do not open a public GitHub issue for security vulnerabilities.

Report vulnerabilities via [GitHub private security advisory](../../security/advisories/new).
This keeps the report confidential until a fix is ready.

Include in your report:

- Description of the vulnerability and its potential impact
- Steps to reproduce or proof-of-concept
- Affected versions or components
- Any suggested mitigations (optional)

## Disclosure process

1. You submit a private advisory.
2. Maintainers acknowledge receipt within 5 business days.
3. Maintainers investigate and develop a fix.
4. A patched release is published.
5. The advisory is made public after the patch is available.

Reporters who follow this process will be credited in the advisory unless they request otherwise.

## Assurance case

Controls in this repository and release pipeline support these claims:

- **Memory and injection safety.** Written entirely in memory-safe Rust; no dynamic code execution and no shell interpolation. Inputs are typed (`clap`) and validated (`serde`/`schemars`); `hwo handoff validate` is the authoritative validator (SPEC §2) and invalid input exits 2 with a hint.
- **Failure containment.** Gates apply their documented fallback rule when Clef is unreachable; outbound network is limited to Cloudflare Workers AI, `git fetch` and `gh` (SPEC §2).
- **Supply chain.** Every dependency is pinned in `Cargo.lock`; release builds use `--locked`; `cargo-deny` checks advisories and licenses in CI; Renovate proposes updates; Actions are SHA-pinned and scanned with zizmor.
- **Release integrity.** Release tags are GPG-signed and must match the `Cargo.toml` version before publish; binaries carry SHA-256 checksums and SLSA build provenance; crates.io publishing uses OIDC trusted publishing from the `release` Environment.
- **Credential hygiene.** No credentials in the tree; Workers AI credentials are supplied at runtime via environment variables; CI runs a secret scan.
- **Change control.** Branch rulesets require GPG-signed commits, the DCO, and the aggregate `CI Result` check; `CODEOWNERS` requests maintainer review on all paths and security-reviewer review on workflows.

Residual risk: Clef model output is advisory; gate rules and fallback decisions run in tested code (`src/gates/`), and judge calls are logged for audit (SPEC §4).

Security self-review conducted 2026-12-25 covering trust boundaries, attack surface, inputs, and supply chain; findings folded into the controls above; no exploitable vulnerabilities identified.

## Scope

This policy applies to code and configuration in this repository.
Dependencies with known vulnerabilities should be reported to their respective upstream projects.

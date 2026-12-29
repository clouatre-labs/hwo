# Roadmap

Released: session worktrees, JSON handoffs with schema validation, the gate set (tier, premise, plan, visual), `judge`, the shared Clef client with a fallback rule, and the decision log with metrics snapshots ([docs/metrics](metrics/README.md)). Changes per version: [GitHub Releases](https://github.com/clouatre-labs/hwo/releases).

Next, within SPEC §2 scope (no daemon, no MCP server, no database; network limited to Cloudflare Workers AI, `git fetch` and `gh`):

- Shrink the residual judge shape-error class: ad-hoc `judge` bodies stay LLM-authored, so shape normalizations keep repairing and logging them (SPEC §1).
- Extend the gate set toward more coder decision points, reusing the fixed-template and tested-rule pattern.

Work is tracked as issues and milestones; SPEC §7 records resolved open items with their probes.

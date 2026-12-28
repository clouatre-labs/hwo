# Roadmap

Released: v0.1.2 through v0.3.5 (2026-12-20 to 2026-12-24) introduced session worktrees, JSON handoffs with schema validation, the gate set (tier, premise, plan, visual, and citation, since removed in #162), `judge`, the shared Clef client with a fallback rule, and the decision log with metrics snapshots ([docs/metrics](metrics/README.md)).

Current: journal diagnostics (why a handoff check failed), advisory JSON mode documentation, and file-map cross-links between SPEC and source.

Next, within SPEC §2 scope (no daemon, no MCP server, no database; network limited to Cloudflare Workers AI and `gh`):

- Shrink the residual judge shape-error class: ad-hoc `judge` bodies stay LLM-authored, so shape normalizations keep repairing and logging them (SPEC §1).
- Extend the gate set toward more coder decision points, reusing the fixed-template and tested-rule pattern.

Work is tracked as issues and milestones; SPEC §8 records resolved open items with their probes.

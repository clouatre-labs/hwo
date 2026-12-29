# Metrics

Aggregate judge-call statistics behind SPEC §1. `scripts/metrics.py` (stdlib Python, one pass per file) prints one JSON object of counts; the dated snapshots in this directory are its committed output.

## Rerun

```sh
python3 -I scripts/metrics.py hwo --exclude-repo clouatre-labs/hwo > docs/metrics/<date>-hwo.json
```

- `hwo` reads the hwo decision log (`${HWO_LOG_DIR:-${XDG_STATE_HOME:-~/.local/state}/hwo}/*.jsonl`, SPEC §4). It keeps rows carrying both `ts` and `repo` (written by hwo), skips invalid JSON lines, and drops each repo named by a repeatable `--exclude-repo` (dev runs); the output reports only `excluded_repos_count`.

## Privacy

Output holds fixed enum keys, `YYYY-MM` months, counts and model ids (any path prefix stripped). It never carries question keys, prompts, answers, error or rejected text, session or issue ids, repo names, hostnames or paths: ad-hoc question keys name people and projects, so no key histogram is emitted.

## 2026-12-20 snapshot

Method: `scripts/metrics.py` at `7202b99`.

2,850 calls, 2026-10 to 2026-12: malformed 256 (9.0%), fallback 238 (8.4%), failed 494 (17.3%), no result 2.

| Kind | Calls | Failed | Rate |
|---|---|---|---|
| Gate-shaped (tier, premise, plan) | 773 | 24 | 3.1% |
| Ad-hoc questions | 2,015 | 409 | 20.3% |
| Unparsed (`questions` not a map) | 62 | 61 | 98.4% |

Shape-related failures: 256 malformed plus 169 shape fallbacks, 425 of 494 (86%).

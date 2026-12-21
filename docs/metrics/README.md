# Metrics

Aggregate judge-call statistics behind SPEC §1, reproducible from local logs. `scripts/metrics.py` (stdlib Python, one pass per file) prints one JSON object of counts; the dated snapshots in this directory are its committed output.

## Rerun

```sh
python3 -I scripts/metrics.py baseline > docs/metrics/<date>-baseline.json
python3 -I scripts/metrics.py hwo --exclude-repo clouatre-labs/hwo > docs/metrics/<date>-hwo.json
```

- `baseline` reads the retired `decisions-judge` MCP calls in pi session logs (`~/.pi/agent/sessions`, tool `decisions-judge_judge`) and Claude Code transcripts (`~/.claude/projects`, tool `mcp__decisions-judge__judge`). It takes about 3 s on 3.2 GB of transcripts.
- `hwo` reads the hwo decision log (`${HWO_LOG_DIR:-${XDG_STATE_HOME:-~/.local/state}/hwo}/*.jsonl`, SPEC §4). It keeps rows carrying both `ts` and `repo` (written by hwo), skips invalid JSON lines, and drops each repo named by a repeatable `--exclude-repo` (dev runs); the output reports only `excluded_repos_count`.

## Privacy

Output holds fixed enum keys, `YYYY-MM` months, counts and model ids (any path prefix stripped). It never carries question keys, prompts, answers, error or rejected text, session or issue ids, repo names, hostnames or paths: ad-hoc question keys name people and projects, so no key histogram is emitted.

## Classification (baseline)

- Calls are deduplicated by call id, keeping the first dated occurrence; results are matched by call id.
- Kind, from the `questions` key set with digits normalized to `N`:
  - `gate`: exactly one of the pre-hwo templates `{tier}`, `{tier_N}`, `{premise_consistent, verdict}`, `{completeness, facts_traceable}`, `{plan_complete}`, `{plan_complete, undeclared_facts}`. `tier_N` matches digits only, so `tier_A` stays ad-hoc.
  - `adhoc`: any other map.
  - `unparsed`: `questions` is not a map (for example a JSON string).
- Outcome, from the judge envelope (the first JSON object in the result text, after any `Error:` prefix): `fallback` when `fallback` is true, `ok` when it has `answers`, `malformed` otherwise, `no_result` when no result was found. Failed is malformed plus fallback.
- Fallback cause: the error text mapped to `shape`, `model_or_network`, `config` or `other`.
- `with_images` counts calls carrying an images map, per kind.

## Caveats

- The corpus is live: transcripts grow and age out, so reruns drift. SPEC §1 cites the dated snapshot, not a rerun.
- Pre-hwo visual gates keyed one question per image name and the citation gate made no judge call, so neither is key-set detectable; image calls (367 in the 2026-12-20 snapshot) count as ad-hoc.
- About 36 gate-intent calls with an extra key (for example `{tier, type}`) fall to ad-hoc. Moving all of them and every unparsed call to `gate` gives about 11.6% gate versus 19.9% ad-hoc failures: the direction holds, the magnitude depends on the classifier.
- The `GATES` table in the script mirrors the pre-hwo templates; hwo-era key names (`direction`, `defect`, `supported_N`) match no baseline call.

## 2026-12-20 snapshot

2,850 calls, 2026-10 to 2026-12: malformed 256 (9.0%), fallback 238 (8.4%), failed 494 (17.3%), no result 2.

| Kind | Calls | Failed | Rate |
|---|---|---|---|
| Gate-shaped (tier, premise, plan) | 773 | 24 | 3.1% |
| Ad-hoc questions | 2,015 | 409 | 20.3% |
| Unparsed (`questions` not a map) | 62 | 61 | 98.4% |

Shape-related failures: 256 malformed plus 169 shape fallbacks, 425 of 494 (86%).

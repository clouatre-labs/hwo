# hwo specification

Status: accepted and implemented. Replaces `decisions-judge-mcp` in the coder skill; `furet` keeps PR review.

## 1. Why

Measured over 2,850 `decisions-judge` calls (2026-10 to 2026-12) in pi session logs and Claude Code transcripts, from the snapshot `docs/metrics/2026-12-20-baseline.json`; method and rerun command in [docs/metrics](metrics/README.md):

| Outcome | Calls | Share |
|---|---|---|
| Malformed arguments (bad JSON, wrong shape) | 256 | 9.0% |
| `{fallback: true}` | 238 | 8.4% |
| Total failures | 494 | 17.3% |

| Kind | Calls | Failed | Rate |
|---|---|---|---|
| Gate-shaped (tier, premise, plan) | 773 | 24 | 3.1% |
| Ad-hoc questions | 2,015 | 409 | 20.3% |
| Unparsed (`questions` not a map) | 62 | 61 | 98.4% |

169 of the fallbacks are also shape errors (choice without criteria, noul criteria, images map), so 425 of the 494 failures (86%) come from the LLM authoring question JSON. hwo removes that class for gates: they build questions from fixed templates; the agent passes flags and file paths only. Ad-hoc `hwo judge` bodies stay LLM-authored: the ported shape normalizations repair and log them, without removing the class.

Second gain: gate rules (thresholds, stop rules, fallback, log lines) move from prose in `SKILL.md`, `gates.md` and `x-gate-rules` into tested code.

## 2. Scope

In: agent sessions on git worktrees, JSON handoffs between agents, Clef decision gates, a raw Clef passthrough.

Provider JSON mode is advisory (Workers AI does not guarantee schema conformance); `hwo handoff check` is the authoritative validator. hwo owns the session state no harness provides (worktree, branch, handoff dir, phase and PR tracking); harness worktree ergonomics (`claude --worktree`, pi subagent isolation) complement it, not replace it.

Out: PR review (furet), any daemon, MCP server or database, network calls other than Cloudflare Workers AI, `git fetch` (`session new`) and `gh` (issue snapshots in `session new`, the squash-merge lookup in `session clean`).

## 3. LLM-facing conventions

- Shape: `hwo <noun> <verb>`; nouns `session`, `handoff`, `gate`, `judge`.
- stdout: exactly one compact JSON object per command, nothing else (`--help` and `--version` print text).
- stderr on error: one JSON object `{"error": "...", "hint": "<the exact fix>"}`; hints name the corrected command or field.
- Exit codes:

  | Code | Meaning | Agent action |
  |---|---|---|
  | 0 | ok / proceed | continue |
  | 1 | decision or refusal: gate stop, close, recheck, rework or defect; `session clean` refused (dirty, broken, unreachable detached HEAD or unmerged) | read `decision` or `error`, follow the skill rule |
  | 2 | invalid input: bad flags or subcommands (clap usage errors, same `{error, hint}` shape), unknown session id, handoff file missing or invalid (`error` is `missing` or `invalid`), malformed `judge` body, unknown `--model` or `HWO_MODEL` | fix per `hint` (missing handoff: re-spawn its author), rerun |
  | 3 | environment unavailable: `git` or `gh` missing or failing, a file system error, all 32 candidate session ids taken, the worktree lock held by another session (§4); for `judge` only, also missing credentials or an unreachable model (prints `{fallback: true}`) | `judge`: continue without the answer; otherwise stop and report |

- Gates never exit 3 for model problems, missing credentials included: they apply their own fallback rule and report `"fallback": true` with exit 0 or 1, as the skill does today. They exit 3 only for git or file system failures.
- Session resolution: `--session <id>`, else inferred when the cwd is inside `.worktrees/<id>`. Delegates never pass paths they can infer.
- Every `--help` ends with one runnable example.

## 4. Storage (zero config)

| Data | Location | Why |
|---|---|---|
| Worktree | `<repo>/.worktrees/<id>` (`<repo>` is the main worktree's top level, so submodules get their own) | unchanged; `new` adds `.worktrees/` to `<git-common-dir>/info/exclude` unless already ignored |
| Session dir | `<git-common-dir>/hwo/<id>/` | shared by all worktrees, invisible to `git status`, survives `git worktree remove` |
| Decision log | `${HWO_LOG_DIR:-${XDG_STATE_HOME:-~/.local/state}/hwo}/<host>.jsonl` | cross-repo telemetry |

- Log lines carry `timestamp` (ISO-8601, seconds), `ts` (Unix seconds, read by `coder-stats.sh` for its window), `repo` (`owner/name` from the origin remote, else the top-level directory name, from the repo the command already resolved), `version` (the hwo version, same source as `hwo --version`) and `duration_ms` (milliseconds from process start to the row write: it includes reading stdin and, for `judge` and the gates, the Clef call, so it is not hwo-alone speed). `<host>` is the short hostname. Each line is one `write` on a file opened with `O_APPEND`. Gates log one row each with the coder log field names plus `model` (the resolved Clef model) and, when the Clef call succeeded and the provider returned usage, `input_tokens` (an integer, absent on fallback and skip rows); gate and `judge` rows carry `session` (`judge`: the id inferred from the cwd, else null); the plan row holds `facts` and `offending` (counts) and `margin` (null without one); `judge` logs one row with stage `judge` and its `normalized` list, or `rejected` (the error) for a body rejected with exit 2; gate and `judge` rows carry `error` (the redacted fallback reason) only when `fallback` is true; `hwo handoff check` and `hwo handoff write` each log one row `{"stage": "handoff", "session", "handoff": "<stage>", "ok", "fields"}` (§5) once the session resolves and the input is read, `fields` naming the same paths the `invalid` hint names, empty on a pass, a missing file, or a file or `write` stdin that is not JSON; a failed `check` row additionally carries `reason` — `missing` (no file), `not_json` (unparseable file), `unreadable` (file that cannot be read, logged with empty `fields`) or no `reason` with named `fields` (validation failure) — while pass rows and `write` rows, ok or failed, carry no `reason`.
- Unlike gates, a handoff log append failure is swallowed: `hwo handoff` never reports `log_error`, so its stdout, stderr and exit code never depend on whether the log is writable.
- The log dir is never relative: a relative `HWO_LOG_DIR` or `XDG_STATE_HOME` is ignored, and without `HOME` the account's home directory is used; when none is known the append fails and the command reports `log_error`.
- Session id: Unix seconds, printed as a string (`"session"`, matching the handoffs' `session_id`). No random source.
- Concurrency: `new` skips ids whose worktree or branch `feat/session-<id>` exists, then claims an id atomically by creating its session dir `<git-common-dir>/hwo/<id>` (`mkdir`, which fails if it exists, so a lost race moves on to the next id); it tries at most 32 ids, then exits 3. A failed `git branch` removes the claimed dir; a failed `git worktree add` removes any worktree it left, deletes that branch and the claimed dir; both exit 3. A concurrent `git fetch` that loses the `origin/<base>` ref lock counts as fetched. Handoff writes are atomic (temp file, `fsync`, `rename`). `git worktree prune` is serialized against in-flight `git worktree add` by a transient lock dir `<git-common-dir>/hwo-lock` (create-new, so one holder wins; released by Drop on exit, including early returns and panics): `new` holds it around its prune and around its add (two sections), `resume` holds one section across its prune and its detached-path add, and `clean` holds it only around the broken-worktree prune. A waiter is bounded at 10 s polling every 25 ms; on timeout it exits 3 with a hint naming the lock dir and to remove it, then rerun. A lock whose stamp (or the dir itself) is older than 600 s belongs to a crashed process and is taken over.
- Handoff file names stay as today (`00-progress.json`, `01a-research-scout.json`, `01b-research-guard.json`, `02-plan.json`, `03-build.json`, `04-validation.json`, `shot-*.png`) plus `issue-<N>.json` and `task.md`.

## 5. Commands

### session

| Command | Does |
|---|---|
| `hwo session new [--base main] [--issue N]... [--task <text>]` | `git worktree prune`, `git fetch origin <base>`, snapshots each issue via `gh issue view N --json number,title,body,url`, claims the session dir (§4), then `git branch --no-track feat/session-<id> origin/<base>` and `git worktree add`; a failed fetch (missing origin or `<base>`) or snapshot exits 3 before any worktree is created; `--task` (for work without an issue, combinable with `--issue`) is stored verbatim as `task.md`, a blank one exits 2 before any git call |
| `hwo session resume [<id> \| --session <id>]` | reattaches worktree and branch as-is, never resets |
| `hwo session list` | id, worktree present, branch, phase from progress, `pr_url` from `04-validation.json` |
| `hwo session clean [<id> \| --session <id>] [--force] [--purge] [--base main]` | removes worktree and branch, never the `<base>` branch, and the placeholder `feat/session-<id>` when `origin/<base>` contains its tip; without `--force` refuses (exit 1) a dirty or broken worktree, a detached HEAD whose commit no local branch or `origin/<base>` contains, or an unmerged branch, and exits 2 when `origin/<base>` is missing; `--force` also removes a broken worktree directory; `--purge` also deletes the session dir |

`--base` values starting with `-` exit 2 (they would reach git as options).

Issue text: the gates that read issue snapshots (`tier`, `premise`, `plan`) also send `task.md`, labelled `task`, after the snapshots.

Outputs:

- `new` and `resume`: `{"session","worktree","branch","dir","issues"}`.
- `list`: `{"sessions":[{"session","worktree","branch","phase","pr_url"}]}`; `worktree` is a bool (false when missing or unreadable by git), `branch` null when gone or detached, `phase` the first phase in `00-progress.json` not marked `done` or `skipped` (`COMPLETE` when all are, null without a readable `phases` object), `pr_url` from `04-validation.json`, null when absent.
- `clean`: `{"session","worktree_removed","branch_removed","purged"}`; `branch_removed` is the deleted branch name or null. A branch counts as merged when `origin/<base>` contains it or `gh pr list --head <branch> --state merged --json headRefOid` finds a PR whose head commit is the local branch tip (squash merges).

### handoff

Stages: `progress`, `scout`, `guard`, `plan`, `build`, `check`.

| Command | Does |
|---|---|
| `hwo handoff write <stage>` | reads stdin, validates, writes the input compact (key order and nulls kept, `check` verdict normalized) atomically, prints `{"path","stage"}`; logs one decision row (§4) |
| `hwo handoff check <stage>` | validates the file in place (agent wrote it directly); logs one decision row (§4) |
| `hwo handoff schema <stage>` | prints the JSON Schema for delegate prompts: one description per field, the schema `write` and `check` validate against |

A body that is not a JSON object is invalid at `top level`. Every `external_facts` entry of `02-plan.json`, in both tiers, is an object with `kind` (string), `value` (non-empty string) and `source` (`issue` when the value is word for word in the issue, else `grounded`).

Validation is tolerant: required fields are type-checked by deserializing into the stage types the schema comes from, optional declared fields are type-checked when present, undeclared fields pass through unchecked; the `invalid` hint names the first failing field by full path (`premise.need.consumer: missing`; deserialization stops there, except the plan's full tier, which still lists every missing key at once, and a `fail` check's blank `retry_instructions`, which is always reported), the file for `check`, and the rerun command with `--session <id>`. Required fields are what consumers read, taken from `agents-shared/coder-*.md`, the skill's "Validation: check" lines and its `00-progress.json` schema, and `references/gates.md` (Plan file):

| Stage | File | Required |
|---|---|---|
| progress | `00-progress.json` | `session_id`, `phases` (object keyed by `SETUP`, `RESEARCH`, `PLAN`, `BUILD`, `CHECK`, `PR_REVIEW`, each optional and `pending`/`in_progress`/`done`/`skipped`; other keys rejected), `next_step`, `relay_count` (integer), `relay_ready` (bool) |
| scout | `01a-research-scout.json` | `recommendation`, `conventions` (array), `file_structure_summary`, `premise.need` (`verdict`: `sound`/`diverges`/`falsified`, `outcome`, `evidence` (array of strings), `consumer`), `premise.now` (`verdict`: `ready`/`blocked`, `preconditions` (array of strings)), `existing_coverage` (array of strings, may be empty) |
| guard | `01b-research-guard.json` | `recommendation`, `risk_analysis` (array), `warnings` (array), `issue_risk.outcome_alternative`, `implementation_constraints` (array of strings, may be empty), `guard_test_gaps` (array; each item has `function`, `predicate` and a `tag` of `happy_path`/`edge_case`; may be empty) |
| plan | `02-plan.json` | `session_id`, `worktree`, `branch`, `overview`; `complexity` (`simple`/`full`) is optional, absent means `simple`; when `full`, also `files` (array), `visual` (array of strings), `steps` (array of strings), `implementation_constraints` (array of strings), `test_strategy` (object), `risks` (array of strings), `external_facts` (array), `tooling` (object), `line_budget.total_max` (integer), `commit_message`, `recommended_approach` |
| build | `03-build.json` | `summary`, `files_changed` (strings), `test_results` (`passed`, `failed`, `skipped` integers) |
| check | `04-validation.json` | `verdict` (`pass`/`pass_with_notes`/`fail`; `PASS`, `PASS WITH NOTES`, `FAIL` accepted and written lowercase), `notes`, `issues` (array); `pr_url` optional (string or null); `retry_instructions` (string) required and non-empty when `verdict` is `fail`, optional otherwise |

Fields without a type note are strings. The remaining fields the agent files ask for (`session_id` in scout, guard, build and check, scout's `relevant_files`/`patterns`/`approaches`, guard's `scout_verification`/`safety_ranking`/`issue_risk.evidence`, check's `timestamp`/`branch`/`plan_requirements`/`checks`/`constraints_verified`/`security_summary`/`security_findings`/`line_count`) are optional: `handoff schema` describes them and their item shapes, `write` and `check` accept their absence. `write` and `check` resolve the session as in section 3 (`--session <id>`, else the cwd); a missing file exits 2 with `error: missing` and a hint to re-spawn its author.

### gate

Each gate reads the session's handoffs, builds its Clef requests from fixed templates, applies its rule, appends one log line, and prints `{"gate","decision","proposal","answers","fallback"}` plus `disagreement` where the gate surfaces one (premise omits the key) and its own fields, `error` (the fallback reason) and `log_error` when the append fails. Gates read handoffs as `hwo handoff check` validates them: a missing file exits 2 with `error: missing` and a hint to re-spawn its author, an invalid one with `error: invalid` and a hint naming the file, the field and the `hwo handoff check <stage> --session <id>` rerun.

| Command | Inputs | Decisions (exit) |
|---|---|---|
| `hwo gate tier --proposed <tier> --files N --lines N [--issue N]...` | issue snapshots (all of the session's when `--issue` is omitted) | `confirm`/`demote`/`escalate` (0); adds `tier` and `noul`. Binary `simple` vs `full`. One `tier_<N>` `noul` per issue, plus `tier_task` for a task (one `tier` question without either), each issue's text under `state.issue_text.tier_<N>`; `min(noul) >= 0.75` and `files <= 1 && lines < 50` yields `simple`, else `full`. Fallback: proposal stands, escalated to `full` when `--files` > 1 or `--lines` >= 50. Skip: the ceiling (`--files` > 1 or `--lines` >= 50) forces `full` whatever the noul answers, so no call is made (`answers` null, `fallback` false, log row still written) |
| `hwo gate premise` | scout (+ guard `issue_risk`, else "none found") + issue snapshots | a `blocked` scout, ranked before the need verdict, gives `stop` (1); `sound`/`diverges` give `proceed` (0); neither makes a request (`answers` null, `fallback` false). A `falsified` scout asks the `work_left` `noul`, pinned with `{true, false}` criteria (true: `outcome` is not reached today and someone needs it, for example the reported cause is wrong but the failure is real; false: `outcome` is already reached or nobody needs it, for example the option already exists and is tested): `proceed` (0, verdict `diverges`) at noul >= 0.75, `close` (1) at noul <= 0.25, `recheck` (1) in between; without a usable answer `recheck` (1) with `fallback: true`. Output adds `verdict`. The report has no `disagreement` key; the log row is always written |
| `hwo gate plan [--issue N]...` | plan + issue snapshots | `proceed` (0), `rework` (1) when the mechanical fact rule finds a fact incomplete and the judge answers `complete` with a signed margin `p(complete) - p(incomplete)` at least 0.10 (pinned constant: conservative round number; a live clef-2 probe on real criteria shows wide margins, 0.7643), or falls back; the `facts_traceable` noul is pinned with `{true, false}` criteria (true: every externally-observable fact passes the fact rule stated in `instructions`; false: at least one fact fails it); missing or non-numeric `probabilities` pin the margin to unknown and never soften. Output adds `offending_facts`, plus `margin` (numeric, or null when probabilities were absent) only on judge-answered runs; gate and log `stage` are `plan_completeness`, as in the skill. Skip: a mechanical `complete` proceeds whatever the judge answers, so no call is made (`answers` null, `fallback` false, log row still written) |
| `hwo gate visual` | `plan.visual[]` + `shot-<slug>.png` | `pass` (0), `defect` (1) with the flagged pages (any `noul` >= 0.5); each page's `defect` noul is pinned with `{true, false}` criteria (true: the defect named in the per-page instructions is visible on this page; false: that defect is not visible on this page); output adds `flagged` and `noul_max`; one request per image; the slug of a page or route trims `/` at both ends and turns inner `/` into `-` (`/` is `index`); a missing screenshot or an invalid plan exits 2; an empty or absent `visual[]` passes with no call and no log row; a failed request proceeds as `pass` with `fallback: true` unless another page is a defect |

Every gate takes `--model` (> `HWO_MODEL` > `clef-2`) and `--session`, before or after the gate name. `--model` is checked against the same possible values as `judge --model`; an unknown `HWO_MODEL` exits 2 with a hint; both happen before any gate work and are the only model problems that are not a fallback.

Templates and thresholds are Rust constants, versioned by `WORDING_VERSION` (logged, as in furet); hwo is their single source.

### judge

`hwo judge [<file>|-] [--model clef|clef-2|clef-flash] [--image <path>]... [--timeout <s>]`

- Input body `{state, questions}`; the shape normalizations and fix hints from `decisions-judge-mcp/schema.mjs` are ported. Each applied normalization is listed in `normalized` (output and log), so the malformed-call metric stays measurable.
- Images are positional, matching the API's `images[]` array: questions refer to "image 1", "image 2" in `--image` order. No name map, which removes the "images map" error class.
- Prints `{answers, model, usage, normalized}` (exit 0) or `{fallback: true, error}` (exit 3), plus `log_error` when the log append fails.
- Exit 2: a body over 256 KiB, more than 64 questions (Cloudflare's per-request cap), a `score` question with images, a question spec with any of its faults (every fault of every question is named in one hint), or a provider token-limit error (HTTP 422; matched against the raw `Request requires N tokens; the maximum is M` form, which remains a substring of the live wrapped message), which exits 2 with a hint naming N, M and telling the caller to shorten `state`; any other provider error stays a fallback (exit 3, `fallback: true`).
- `questions` also accepts an array of specs, each keyed by its first string-valued `id` or `name`; two entries resolving to the same key exit 2 naming the key and both indices.
- For ad-hoc decisions; replaces the `judge` rule in the global `AGENTS.md`.

### Clef client (shared by gate and judge)

- `POST https://api.cloudflare.com/client/v4/accounts/{CLOUDFLARE_ACCOUNT_ID}/ai/run/@cf/cloudflare/<model>`, bearer `CLOUDFLARE_API_TOKEN`; body `{model, state, questions[, images]}` with `model` always injected (required by all three models); `--model` > `HWO_MODEL` > `clef-2`.
- One HTTP agent per process (`gate visual` reuses it across pages). Timeout 30 s (60 s with images), one budget across all attempts and waits. Retries: 2, on 429 and transport errors only, honoring `Retry-After` in seconds, the only form Cloudflare sends (capped at 10 s; any other value falls back to the linear backoff); a retry that would not fit the budget is not made. A 429 with Cloudflare error code 3036 or 4006 (daily allocation exhausted) and every other status fail fast.
- The REST response `{result, success, errors, messages}` is unwrapped to `result.{answers, model, usage}`; `success: false` or a non-empty `errors` becomes the fallback `error` text.
- Images: PNG/JPEG/WebP data URLs, no remote URLs. Limits checked per model before the request:

  | Model | Max images | Per image | Total decoded |
  |---|---|---|---|
  | clef, clef-flash | 4 | 4 MiB, 16 MP | 8 MiB |
  | clef-2 | 32 (documented: 12 when each image gets its own question; not checked) | not documented | 16 MiB |

  Byte limits only; the megapixel limit and the documented 13 MiB body limit are left to the API (decisions-judge-mcp verified in 2026-12 that Cloudflare accepts larger bodies). `gate visual` sends one image per request: no positional references, no batching, only the per-image limits apply. Third-party reports describe clef-2 as order-sensitive across images (reversing five identical screenshots changed the picked image; no vendor-doc basis), so `judge --help` tells authors to add a `none` option to any choice across images as a precaution; the 2026-12-29 ablation counter-run (9-option cross-image choice, no none option) produced no wrong-image picks, with mirror-orientation stability 0.98.
- Token and account id redacted from every error string.
- Oversized token-limit and state-size failures are HTTP 422, not silent truncation: text-only oversized states return HTTP 422 rather than being truncated (probed 2026-12-29 in this repo: a 240,247-token digit state on clef-2 against its 65,536 max; theopenco/llmgateway#5763, 2026-12-24, string and object states). The model pages' truncation claim applies to media versus remaining space, not text-only oversized states.
- Model facts (hosted context, distinct from self-hosted weights claims): clef-2 has a 65,536-token context at $0.24/M input (Qwen4-35B-A3B backbone, 32 images max); clef-flash has a 24,576-token hosted context at $0.038/M input (2026-10-09 Cloudflare changelog).
- clef-omni (`@cf/cloudflare/clef-omni`, 2026-10-09; 30B-A3B MoE, 64K context, $0.15/M input, zero data retention, adds `audio[]` max 4 / 300 s / 8 MiB and `videos[]` max 2 / 60 s / 16 MiB at 2 fps; leads intent classification, trails clef on reasoning and workflow evals) is excluded from MODELS for now: no audio/video need in current coding pipelines and weaker reasoning (KISS). The 2026-12-29 tick-triage ablation corroborates on the identical image-choice request shape over REST: omni cleared 4/75 vs clef-2's 30/75. Revisit when a coder pipeline needs audio or video evidence judged.
- Token-limit errors arrive wrapped (probed 2026-12-29, hwo judge on clef-2 with a 240,349-byte body): HTTP 422 with message `AiError: AiError: Request requires N tokens; the maximum is M (<uuid>)`. hwo's parser matches the raw `Request requires N tokens; the maximum is M` substring inside the wrapped message (parser fix merged as PR #175, 2026-12-29).
- Sister implementation: furet (`clouatre-labs/furet.sh`, `src/decision/client.rs`) runs the same protocol as a deliberate minimal copy (clef-2 only, no images, one call, no retry, Layer-0 degrade). A shared crate was evaluated 2026-12-24 and rejected: the duplicated surface is ~250 lines of stable protocol, less than the release pipeline a crate would add. Protocol-level facts and fixes (endpoint, envelope, caps, provider error codes) apply to both repos; mirror them. The slash-in-choice-ID rejection is retired as a live fact: re-verified accepted on clef, clef-2 and clef-flash 2026-12-29 (hwo judge, choice criterion `ok/signed`); cloudflare/ai#702 is kept as history.

## 6. Architecture

One binary crate, no async.

```text
src/main.rs        clap derive, JSON output, exit codes
src/git.rs         std::process::Command wrappers for git and gh
src/session.rs     new, resume, list, clean
src/handoff.rs     stage schemas (schemars), validation, atomic write
src/clef/          judge command, model selection, body cap (mod.rs); normalization (normalize.rs), spec validation (validate.rs), images (images.rs), request, retry, redaction (client.rs)
src/log.rs         jsonl append
src/gates/mod.rs   shared gate plumbing: session, issue text, validated handoff loader, ask/parse/fallback, report
src/gates/{tier,premise,plan,visual}.rs
```

Gate logic is pure functions (`questions` and `decide`, plus `propose` in premise and plan) tested without network, as in `furet/src/decision/`.

### Dependencies (latest stable, verified on crates.io 2026-12-19)

| Crate | Version | Use |
|---|---|---|
| clap | 4.6 (derive) | CLI; "did you mean" suggestions help LLMs |
| serde | 1.0.230 | types |
| serde_json | 1.0.157 | I/O |
| serde_path_to_error | 0.1.20 | `handoff` validation errors by path |
| schemars | 1.2.3 (JSON Schema 2020-12) | `handoff schema` |
| ureq | 3.6 (json; default rustls with aws-lc-rs + gzip) | blocking HTTPS, same as furet |
| base64 | 0.23 | image data URLs |
| jiff | 1.1.1 (`default-features = false`, `std`, which implies `alloc`) | ISO-8601 timestamps; no tz database |
| gethostname | 1.1 | log file name |

Dev: `assert_cmd` 2.2, `tempfile` 3.27 (integration tests on a temp git repo).

Rejected: anyhow (its one call site formatted an I/O error; `std::io::Result` with the path in the message suffices), tokio and reqwest (no concurrency needed), fs2 (unmaintained since 2018; the one lock is an atomic `mkdir`), thiserror (no library), jsonschema (~52 transitive crates and frequent breaking 0.x releases; serde types validate), gix (shelling out to git matches the skill today), tracing (no async), mock HTTP crates (gate logic is pure).

Scaffold: create the repo from `clouatre-labs/template-code-repo` (governance files, REUSE, commitlint, markdownlint), then copy the Rust pieces from furet (`rust-toolchain.toml`, `deny.toml`, CI and release workflows).

Toolchain: pinned in `rust-toolchain.toml`, edition 2024; CI as furet (`clippy --profile ci`, `cargo test`, `cargo deny`); release as furet, in `.github/workflows/release.yml` (AGENTS.md, Releases).

Release profile (`Cargo.toml`): `opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`, `strip = "symbols"`; panic strategy stays `unwind` so a panic keeps the Rust exit code 101 that §3 owns and destructors run. Rationale, measured 2026-12-21 (hyperfine, macOS arm64, builds differing only in opt-level, all with fat LTO + one codegen unit + stripped symbols): shipped tar.gz archive 2.5 to 1.4 MB (-44%; the raw binary is 6.1 to 2.9 MB, most of the stock size is compressed away by gzip); on the JSON hot path (`handoff check` over a 1.5 MB plan) `3` was 16.7 ms against `"s"`'s 17.5 ms and startup (`--version`, `session list`) was within noise, so the 1.4 MB of raw size that `3` costs buys under 2 ms on any shipped command. `"z"` (2.4 MB raw) ties `"s"` here but suppresses loop vectorization and inlining, a measured 10-35% regression risk on serde-heavy paths elsewhere; `panic = "abort"` was rejected on exit-code semantics, not size.

## 7. Migration

1. **hwo v0.1:** `session`, `handoff`, `judge`, `gate tier`. Then the coder skill PR: setup block, handoff validation and the tier gate call hwo.
2. **hwo v0.2:** `gate premise|plan|visual|citation` (`citation` was later removed, #162). Then a skill PR that deletes `gates.md` payloads and `x-gate-rules`.
3. **Consumers:** `extensions/coder-relay` and `scripts/pi-coder-stats.py` read the new session dir; `coder-stats.sh` and `figures/` read the new log path; copy the old `coder-log/<host>.jsonl` into the new log once.
4. **Decommission:** remove the `decisions-judge` MCP entry from client configs in dotfiles, `npm deprecate decisions-judge-mcp`, archive the repo.

Validation of the cut-over: rerun the pi-log failure count above on sessions after step 1; target near 0% malformed calls.

## 8. Open items

- Resolved 2026-12-19: clef-2 resolves "image N" references by `images[]` order. Probe: two solid 64x64 PNGs (red, blue), one choice question per image with a `none` option, sent through `hwo judge --image` in both orders; each answer matched its position with p >= 0.996.
- Resolved 2026-12-29: first recorded margin distribution for a cross-image choice question, from the tick-triage-exhibit tilemargin run (source `tuning/methods/tilemargin/report.json`): 150 nine-way choice margins (top option minus runner-up probability) are sharply bimodal, min 0.018, median 0.9686, p90 0.9892; 4/150 fall below the plan gate's `MARGIN` (0.10) and 30/150 below the recorded 0.7643 noul probe margin. Margin semantics differ (choice argmax gap vs signed `p(complete) - p(incomplete)` noul difference), so this does not calibrate `MARGIN`; it is the nearest recorded kin and evidence that choice-question margins are flag-grade, not graded signal, which supports the gate's threshold design.

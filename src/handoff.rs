// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo handoff`: stage schemas (schemars), validation, atomic write (SPEC §5).
//!
//! Each stage type declares the fields consumers read and the optional ones
//! agents write; others pass through, and `write` stores the input itself, compacted.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use clap::{Subcommand, ValueEnum};
use schemars::schema_for;
use serde_json::{Value, json};

use crate::{Code, Outcome, log, session};

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    verb: Verb,
}

#[derive(Subcommand)]
enum Verb {
    /// Validate stdin and write it compact and atomically into the session dir
    #[command(after_help = "Example: hwo handoff write plan --session 1766100000 < plan.json")]
    Write {
        stage: Stage,
        /// Session id; inferred when the cwd is inside .worktrees/<id>
        #[arg(long)]
        session: Option<u64>,
    },
    /// Validate a handoff file an agent wrote directly
    #[command(after_help = "Example: hwo handoff check plan --session 1766100000")]
    Check {
        stage: Stage,
        /// Session id; inferred when the cwd is inside .worktrees/<id>
        #[arg(long)]
        session: Option<u64>,
    },
    /// Print the stage's JSON Schema (2020-12) for delegate prompts
    #[command(after_help = "Example: hwo handoff schema scout")]
    Schema { stage: Stage },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Stage {
    Progress,
    Scout,
    Guard,
    Plan,
    Build,
    Check,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::Progress => "progress",
            Stage::Scout => "scout",
            Stage::Guard => "guard",
            Stage::Plan => "plan",
            Stage::Build => "build",
            Stage::Check => "check",
        }
    }

    pub fn file(self) -> &'static str {
        match self {
            Stage::Progress => "00-progress.json",
            Stage::Scout => "01a-research-scout.json",
            Stage::Guard => "01b-research-guard.json",
            Stage::Plan => "02-plan.json",
            Stage::Build => "03-build.json",
            Stage::Check => "04-validation.json",
        }
    }

    pub fn author(self) -> &'static str {
        match self {
            Stage::Progress | Stage::Plan => "the orchestrator",
            Stage::Scout => "coder-scout",
            Stage::Guard => "coder-guard",
            Stage::Build => "coder-build",
            Stage::Check => "coder-check",
        }
    }
}

/// Stage types: schemars derives the schema from them and `validate` deserializes
/// a body into them, then drops it, so fields are never read.
#[expect(dead_code)]
mod types {
    use schemars::JsonSchema;
    use serde::Deserialize;
    use serde::de::IntoDeserializer;
    use serde_json::{Map, Value};

    #[derive(Default, JsonSchema, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum PhaseStatus {
        #[default]
        Pending,
        InProgress,
        Done,
        Skipped,
    }

    #[derive(Default, JsonSchema, Deserialize)]
    #[serde(default, deny_unknown_fields, rename_all = "SCREAMING_SNAKE_CASE")]
    pub struct Phases {
        /// Worktree and session setup.
        setup: PhaseStatus,
        /// Scout and guard research.
        research: PhaseStatus,
        /// Plan written and gated.
        plan: PhaseStatus,
        /// Implementation and tests.
        build: PhaseStatus,
        /// Validation of the build.
        check: PhaseStatus,
        /// Pull request review.
        pr_review: PhaseStatus,
    }

    /// 00-progress.json, written by the orchestrator and read by its successors and coder-relay.
    #[derive(JsonSchema, Deserialize)]
    pub struct Progress {
        /// Session id.
        session_id: String,
        /// Status of each pipeline phase; absent means pending.
        phases: Phases,
        /// Exact next action for a successor.
        next_step: String,
        /// Relays so far; above 30 the successor asks the user.
        relay_count: u32,
        /// True when the orchestrator hands off to a successor.
        relay_ready: bool,
    }

    // serde's externally tagged unit variants otherwise admit `{"falsified": null}`.
    fn plain_string<'de, D, T>(d: D) -> Result<T, D::Error>
    where
        D: serde::Deserializer<'de>,
        T: Deserialize<'de>,
    {
        T::deserialize(String::deserialize(d)?.into_deserializer())
    }

    fn non_empty<'de, D>(d: D) -> Result<String, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(d)?;
        if s.is_empty() {
            return Err(serde::de::Error::custom("empty string"));
        }
        Ok(s)
    }

    #[derive(JsonSchema, Deserialize)]
    #[serde(rename_all = "lowercase")]
    pub enum FactSource {
        Issue,
        Grounded,
    }

    #[derive(JsonSchema, Deserialize)]
    pub struct Fact {
        /// What the fact is about.
        kind: String,
        /// The fact itself.
        #[serde(deserialize_with = "non_empty")]
        #[schemars(length(min = 1))]
        value: String,
        /// Is issue only when the value is word for word in the issue, else grounded.
        #[serde(deserialize_with = "plain_string")]
        source: FactSource,
    }

    #[derive(JsonSchema, Deserialize)]
    #[serde(rename_all = "lowercase")]
    pub enum NeedVerdict {
        Sound,
        Diverges,
        Falsified,
    }

    #[derive(JsonSchema, Deserialize)]
    #[serde(rename_all = "lowercase")]
    pub enum NowVerdict {
        Ready,
        Blocked,
    }

    #[derive(JsonSchema, Deserialize)]
    pub struct Need {
        /// Verdict on the need.
        #[serde(deserialize_with = "plain_string")]
        verdict: NeedVerdict,
        /// One-sentence outcome, distinct from the issue's mechanism.
        outcome: String,
        /// Each item gives the location and what it shows, for example: src/cli.rs:40: the json flag is already parsed.
        evidence: Vec<String>,
        /// Who or what consumes the outcome; unstated fails the premise gate.
        consumer: String,
    }

    #[derive(JsonSchema, Deserialize)]
    pub struct Now {
        /// Blocked only when something outside this change must land first; a gap this change can fill is ready.
        #[serde(deserialize_with = "plain_string")]
        verdict: NowVerdict,
        /// Repo facts the issue assumes, each marked verified or unverified.
        preconditions: Vec<String>,
    }

    #[derive(JsonSchema, Deserialize)]
    pub struct Premise {
        /// Is the need real.
        need: Need,
        /// Can the change land now.
        now: Now,
    }

    /// 01a-research-scout.json, written by coder-scout.
    #[derive(JsonSchema, Deserialize)]
    pub struct Scout {
        /// Session id echoed from the orchestrator; optional.
        session_id: Option<String>,
        /// Chosen approach and why.
        recommendation: String,
        /// Conventions the change must follow.
        conventions: Vec<Value>,
        /// One paragraph on the repo layout.
        file_structure_summary: String,
        /// Premise verdicts for the premise gate.
        premise: Premise,
        /// Files worth reading, each with path, line_range and role; optional.
        #[serde(default)]
        relevant_files: Vec<Value>,
        /// Reusable implementation patterns found in the repo; optional.
        #[serde(default)]
        patterns: Vec<String>,
        /// Candidate approaches with name, description, pros, cons, complexity and files touched; optional.
        #[serde(default)]
        approaches: Vec<Value>,
        /// Test names and behaviors research already covers, each as name: behavior; may be empty.
        existing_coverage: Vec<String>,
    }

    #[derive(JsonSchema, Deserialize)]
    pub struct IssueRisk {
        /// Better mechanism or outcome the issue forecloses, or none found.
        outcome_alternative: String,
        /// References backing the alternative; optional.
        #[serde(default)]
        evidence: Vec<String>,
    }

    #[derive(JsonSchema, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum TestGapTag {
        /// Behavior reachable through the documented entry point.
        HappyPath,
        /// Behavior only reachable at a boundary or in a corner.
        EdgeCase,
    }

    #[derive(JsonSchema, Deserialize)]
    pub struct TestGap {
        /// Production function or component the behavior belongs to.
        function: String,
        /// Observable predicate the tests must show.
        predicate: String,
        /// Whether the behavior is a happy path or an edge case.
        tag: TestGapTag,
    }

    /// 01b-research-guard.json, written by coder-guard.
    #[derive(JsonSchema, Deserialize)]
    pub struct Guard {
        /// Session id echoed from the orchestrator; optional.
        session_id: Option<String>,
        /// Chosen approach and why.
        recommendation: String,
        /// Checks guard re-ran on scout findings, each with check and result; optional.
        #[serde(default)]
        scout_verification: Vec<Value>,
        /// Risk assessment per approach; each item names the approach with risk level, breaking changes, blast radius, dependency risk, test gaps, rollback difficulty and edge cases.
        risk_analysis: Vec<Value>,
        /// Overall safety rank of the chosen approach; optional.
        safety_ranking: Option<String>,
        /// Critical warnings for the plan.
        warnings: Vec<Value>,
        /// Risk in the issue's own ask.
        issue_risk: IssueRisk,
        /// Must and must-not rules the build inherits from guard; may be empty.
        implementation_constraints: Vec<String>,
        /// Test gaps scout missed; each item carries function, predicate and tag; may be empty.
        guard_test_gaps: Vec<TestGap>,
    }

    #[derive(Default, JsonSchema, Deserialize)]
    #[serde(rename_all = "lowercase")]
    pub enum Complexity {
        #[default]
        Simple,
        Full,
    }

    #[derive(Default, JsonSchema, Deserialize)]
    pub struct LineBudget {
        /// Maximum changed lines, tests included.
        total_max: u64,
    }

    // `complexity` and the full-tier fields below default when absent (the
    // simple tier); `validate` re-checks them against `PLAN_FULL_KEYS` when `complexity`
    // is `full` (not a doc comment: schemars reads `///` into the schema).
    /// 02-plan.json, written by the orchestrator; the simple tier writes the first four fields only.
    #[derive(JsonSchema, Deserialize)]
    pub struct Plan {
        /// Session id.
        session_id: String,
        /// Absolute worktree path.
        worktree: String,
        /// Feature branch name.
        branch: String,
        /// Two or three sentence summary.
        overview: String,
        /// Tier; absent means simple.
        #[serde(default)]
        complexity: Complexity,
        /// Files to touch, each with path and line_range.
        #[serde(default)]
        files: Vec<Value>,
        /// Pages or routes to screenshot; empty for non-UI changes.
        #[serde(default)]
        visual: Vec<String>,
        /// Ordered implementation steps.
        #[serde(default)]
        steps: Vec<String>,
        /// Must and must-not rules for the build.
        #[serde(default)]
        implementation_constraints: Vec<String>,
        /// Test behaviors and existing coverage.
        #[serde(default)]
        test_strategy: Map<String, Value>,
        /// Risks carried over from the guard analysis.
        #[serde(default)]
        risks: Vec<String>,
        /// External facts with kind, value and source.
        #[serde(default)]
        external_facts: Vec<Fact>,
        /// Language, test command, linter and formatter.
        #[serde(default)]
        tooling: Map<String, Value>,
        /// Line budget for the change.
        #[serde(default)]
        line_budget: LineBudget,
        /// Conventional commit subject.
        #[serde(default)]
        commit_message: String,
        /// Chosen approach, reasoned from scout and guard.
        #[serde(default)]
        recommended_approach: String,
    }

    /// 03-build.json, written by coder-build.
    #[derive(JsonSchema, Deserialize)]
    pub struct Build {
        /// Session id echoed from the orchestrator; optional.
        session_id: Option<String>,
        /// Brief description of the change.
        summary: String,
        /// Files BUILD changed; CHECK stages exactly these.
        files_changed: Vec<String>,
        /// Test counts CHECK reads.
        test_results: TestResults,
    }

    #[derive(JsonSchema, Deserialize)]
    pub struct TestResults {
        /// Tests that passed.
        passed: u64,
        /// Tests that failed.
        failed: u64,
        /// Tests skipped or ignored.
        skipped: u64,
    }

    #[derive(JsonSchema, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum CheckVerdict {
        Pass,
        PassWithNotes,
        Fail,
    }

    /// 04-validation.json, written by coder-check.
    #[derive(JsonSchema, Deserialize)]
    pub struct Validation {
        /// Session id echoed from the orchestrator; optional.
        session_id: Option<String>,
        /// Overall verdict; PASS, PASS WITH NOTES and FAIL are stored lowercase.
        verdict: CheckVerdict,
        /// Summary of the validation.
        notes: String,
        /// When validation ran; optional.
        timestamp: Option<String>,
        /// Feature branch the validation ran on; optional.
        branch: Option<String>,
        /// Issues found; empty on a clean pass.
        issues: Vec<Value>,
        /// Pull request URL, null before one exists.
        pr_url: Option<String>,
        /// What BUILD must redo on a fail; one actionable item per failing check; required and non-empty only when the verdict is fail.
        retry_instructions: Option<String>,
        /// Requirements the plan promised, for the record; optional.
        #[serde(default)]
        plan_requirements: Vec<String>,
        /// Checks that ran, each with name, status and notes; optional.
        #[serde(default)]
        checks: Vec<Value>,
        /// Plan and guard constraints verified against the diff, each with constraint, status and notes; optional.
        #[serde(default)]
        constraints_verified: Vec<Value>,
        /// Count of security findings per severity; optional.
        #[serde(default)]
        security_summary: Map<String, Value>,
        /// Security findings, each with severity, pattern id, description, file path and line number; optional.
        #[serde(default)]
        security_findings: Vec<Value>,
        /// Changed-line counts against the plan budget; optional.
        #[serde(default)]
        line_count: Map<String, Value>,
    }
}

/// Plan keys required when `complexity` is `full`.
const PLAN_FULL_KEYS: [&str; 11] = [
    "files",
    "visual",
    "steps",
    "implementation_constraints",
    "test_strategy",
    "risks",
    "external_facts",
    "tooling",
    "line_budget",
    "commit_message",
    "recommended_approach",
];

/// JSON Schema (2020-12) for a stage, from the same types `validate` deserializes into.
pub fn schema(stage: Stage) -> Value {
    let mut schema = match stage {
        Stage::Progress => schema_for!(types::Progress),
        Stage::Scout => schema_for!(types::Scout),
        Stage::Guard => schema_for!(types::Guard),
        Stage::Build => schema_for!(types::Build),
        Stage::Check => schema_for!(types::Validation),
        Stage::Plan => schema_for!(types::Plan),
    }
    .to_value();
    strip(&mut schema);
    if stage == Stage::Plan {
        // The simple tier writes the first four fields; full requires the rest.
        schema["required"] = json!(["session_id", "worktree", "branch", "overview"]);
        schema["if"] = json!({
            "properties": {"complexity": {"const": "full"}},
            "required": ["complexity"],
        });
        schema["then"] = json!({ "required": PLAN_FULL_KEYS });
    }
    if stage == Stage::Check {
        // A fail must carry actionable retry instructions; a pass may omit them.
        schema["if"] = json!({
            "properties": {"verdict": {"const": "fail"}},
            "required": ["verdict"],
        });
        schema["then"] = json!({
            "required": ["retry_instructions"],
            "properties": {"retry_instructions": {"type": "string", "minLength": 1}},
        });
    }
    schema
}

/// Drops keys delegates do not need (`title`, `format`, `items: true`,
/// `additionalProperties: true`, `default` added by the Plan full-tier
/// fields' `#[serde(default)]`), so delegates read fewer tokens.
fn strip(schema: &mut Value) {
    if let Some(map) = schema.as_object_mut() {
        map.retain(|k, v| !(k == "title" || k == "format" || k == "default" || *v == true));
        map.values_mut().for_each(strip);
    }
}

/// Validate a handoff body, which must be a JSON object, by deserializing it into
/// the stage's type; returns it with a check verdict normalized, or the failing field
/// as a `(path, reason)` pair (for `plan`, a non-object `external_facts` entry first),
/// plus (for `plan`) every `PLAN_FULL_KEYS` entry still missing in the full tier, and
/// (for a `fail` check) a blank `retry_instructions`.
pub fn validate(stage: Stage, value: &Value) -> Result<Value, Vec<(String, String)>> {
    let mut value = value.clone();
    if stage == Stage::Check {
        normalize_verdict(&mut value);
    }
    // serde reads a struct from a sequence, so objects are checked first.
    if !value.is_object() {
        return Err(vec![("top level".to_string(), NOT_OBJECT.to_string())]);
    }
    let mut errors: Vec<(String, String)> = non_object_fact(stage, &value)
        .or_else(|| deserialize_stage(stage, &value).err())
        .into_iter()
        .collect();
    if stage == Stage::Plan {
        errors.extend(missing_plan_keys(&value));
    }
    if stage == Stage::Check {
        errors.extend(missing_retry_instructions(&value));
    }
    if errors.is_empty() {
        Ok(value)
    } else {
        Err(errors)
    }
}

const NOT_OBJECT: &str = "expected a JSON object";

/// The first plan `external_facts` entry that is not an object.
fn non_object_fact(stage: Stage, value: &Value) -> Option<(String, String)> {
    let facts = value["external_facts"].as_array()?;
    let i = facts.iter().position(|f| !f.is_object())?;
    (stage == Stage::Plan).then(|| (format!("external_facts[{i}]"), NOT_OBJECT.to_string()))
}

/// Deserialize `value` into `stage`'s type, discarding it: only the first failing
/// field (by path) is reported, since deserialization stops there.
fn deserialize_stage(stage: Stage, value: &Value) -> Result<(), (String, String)> {
    macro_rules! check {
        ($t:ty) => {
            serde_path_to_error::deserialize::<_, $t>(value.clone())
                .map(drop)
                .map_err(path_error)
        };
    }
    match stage {
        Stage::Progress => check!(types::Progress),
        Stage::Scout => check!(types::Scout),
        Stage::Guard => check!(types::Guard),
        Stage::Plan => check!(types::Plan),
        Stage::Build => check!(types::Build),
        Stage::Check => check!(types::Validation),
    }
}

/// `(path, reason)` from a `serde_path_to_error` failure: a "missing field `x`"
/// becomes `<parent>.x: missing` (the library's path stops at the containing
/// object); every other message is serde's own, as `<path>: <message>`. An empty
/// path (the body itself, or the containing object at the root) reads as
/// `top level` only when there is no field name to append.
fn path_error(err: serde_path_to_error::Error<serde_json::Error>) -> (String, String) {
    let path = err.path().to_string();
    let parent = if path == "." { String::new() } else { path };
    let message = err.inner().to_string();
    if let Some(field) = message
        .strip_prefix("missing field `")
        .and_then(|rest| rest.strip_suffix('`'))
    {
        let full = if parent.is_empty() {
            field.to_string()
        } else {
            format!("{parent}.{field}")
        };
        return (full, "missing".to_string());
    }
    let full = if parent.is_empty() {
        "top level".to_string()
    } else {
        parent
    };
    (full, message)
}

/// Every `PLAN_FULL_KEYS` entry absent from `value`, when `complexity` is `full`;
/// empty for the simple tier.
fn missing_plan_keys(value: &Value) -> Vec<(String, String)> {
    if value.get("complexity").and_then(Value::as_str) != Some("full") {
        return Vec::new();
    }
    PLAN_FULL_KEYS
        .iter()
        .filter(|key| value.get(**key).is_none())
        .map(|key| (key.to_string(), "missing".to_string()))
        .collect()
}

/// `retry_instructions` when a `fail` body leaves it absent, null or blank; empty
/// otherwise (a non-string value is already a deserialize error).
fn missing_retry_instructions(value: &Value) -> Vec<(String, String)> {
    let failed = value.get("verdict").and_then(Value::as_str) == Some("fail");
    let populated = value
        .get("retry_instructions")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    (failed && !populated)
        .then(|| ("retry_instructions".to_string(), "missing".to_string()))
        .into_iter()
        .collect()
}

/// `path: reason` for each failing field, joined by `; `: the stderr error text.
fn join_errors(errors: &[(String, String)]) -> String {
    errors
        .iter()
        .map(|(path, reason)| format!("{path}: {reason}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The skill's prose forms (`PASS`, `PASS WITH NOTES`, `FAIL`) to the enum value.
fn normalize_verdict(value: &mut Value) {
    let canonical = match value.get("verdict").and_then(Value::as_str) {
        Some("PASS") => "pass",
        Some("PASS WITH NOTES") => "pass_with_notes",
        Some("FAIL") => "fail",
        _ => return,
    };
    value["verdict"] = json!(canonical);
}

/// Repo, session id and dir from `--session` or the cwd (SPEC §3), dir created if absent.
fn session_dir(id: Option<u64>) -> Result<(session::Repo, u64, PathBuf), Outcome> {
    let (repo, session) = session::resolve(id)?;
    fs::create_dir_all(&session.dir).map_err(|e| {
        Outcome::fail(
            Code::Unavailable,
            format!("cannot create {}: {e}", session.dir.display()),
            "check permissions on the git common dir",
        )
    })?;
    Ok((repo, session.id, session.dir))
}

/// Why a failed `handoff check` failed, on its decision-log row (SPEC §4).
const REASON_MISSING: &str = "missing";
const REASON_NOT_JSON: &str = "not_json";
const REASON_UNREADABLE: &str = "unreadable";

/// One decision-log row per `handoff check` or `handoff write` call, naming the fields
/// the stderr hint names when invalid; `reason` names why a failed check failed, only
/// on its row. Any log failure is swallowed so stdout, stderr and the exit code of the
/// handoff command stay unchanged.
fn log_handoff(
    repo: &session::Repo,
    stage: Stage,
    id: u64,
    ok: bool,
    fields: &[String],
    reason: Option<&str>,
) {
    let row = match reason {
        Some(reason) => json!({
            "stage": "handoff",
            "session": id.to_string(),
            "handoff": stage.name(),
            "ok": ok,
            "fields": fields,
            "reason": reason,
        }),
        None => json!({
            "stage": "handoff",
            "session": id.to_string(),
            "handoff": stage.name(),
            "ok": ok,
            "fields": fields,
        }),
    };
    let _ = log::append(row, Some(repo));
}

/// `invalid` naming the failing field(s) and the exact rerun command.
fn invalid(stage: Stage, verb: &str, id: u64, reason: &str) -> Outcome {
    Outcome::fail(
        Code::Invalid,
        "invalid",
        format!(
            "{reason}; fix it and rerun `hwo handoff {verb} {} --session {id}`",
            stage.name()
        ),
    )
}

/// `text` (valid JSON) without whitespace outside strings, keys in input
/// order; a top-level `verdict` string is replaced by `verdict` when given.
fn compact(text: &str, verdict: Option<&Value>) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut depth, mut string_start, mut escaped) = (0, None, false);
    for c in text.chars() {
        if let Some(start) = string_start {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                string_start = None;
                if let Some(verdict) = verdict
                    && depth == 1
                    && out[..start].ends_with("\"verdict\":")
                {
                    out.truncate(start);
                    out.push_str(&verdict.to_string());
                }
            }
            continue;
        }
        match c {
            '"' => string_start = Some(out.len()),
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            c if c.is_ascii_whitespace() => continue,
            _ => {}
        }
        out.push(c);
    }
    out
}

/// Write `body` to `path` through a synced temp file and `rename`.
fn write_atomic(path: &Path, body: &str) -> io::Result<()> {
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let result = File::create(&tmp)
        .and_then(|mut file| {
            file.write_all(body.as_bytes())
                .and_then(|()| file.sync_all())
        })
        .and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn write(stage: Stage, session: Option<u64>) -> Outcome {
    let (repo, id, dir) = match session_dir(session) {
        Ok(found) => found,
        Err(outcome) => return outcome,
    };
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        return invalid(stage, "write", id, &format!("stdin is unreadable: {e}"));
    }
    let value: Value = match serde_json::from_str(&input) {
        Ok(value) => value,
        Err(e) => {
            log_handoff(&repo, stage, id, false, &[], None);
            return invalid(stage, "write", id, &format!("stdin is not JSON: {e}"));
        }
    };
    let valid = match validate(stage, &value) {
        Ok(valid) => valid,
        Err(errors) => {
            log_handoff(&repo, stage, id, false, &paths(&errors), None);
            return invalid(stage, "write", id, &join_errors(&errors));
        }
    };
    let verdict = valid.get("verdict").filter(|_| stage == Stage::Check);
    let path = dir.join(stage.file());
    if let Err(e) = write_atomic(&path, &compact(&input, verdict)) {
        return Outcome::fail(
            Code::Unavailable,
            format!("cannot write {}: {e}", path.display()),
            "check permissions and free space in the session dir",
        );
    }
    log_handoff(&repo, stage, id, true, &[], None);
    report(&path, stage)
}

fn check(stage: Stage, session: Option<u64>) -> Outcome {
    let (repo, id, dir) = match session_dir(session) {
        Ok(found) => found,
        Err(outcome) => return outcome,
    };
    let path = dir.join(stage.file());
    match validated(stage, &dir, id) {
        Ok(Some(_)) => {
            log_handoff(&repo, stage, id, true, &[], None);
            report(&path, stage)
        }
        Ok(None) => {
            log_handoff(&repo, stage, id, false, &[], Some(REASON_MISSING));
            missing(&path, stage)
        }
        Err((outcome, fields)) => {
            match &fields {
                // Not JSON (empty field list) or invalid (named paths).
                Some(fields) if fields.is_empty() => {
                    log_handoff(&repo, stage, id, false, fields, Some(REASON_NOT_JSON));
                }
                Some(fields) => log_handoff(&repo, stage, id, false, fields, None),
                // Unreadable: logged with empty fields.
                None => log_handoff(&repo, stage, id, false, &[], Some(REASON_UNREADABLE)),
            }
            outcome
        }
    }
}

/// The `stage` handoff in session `id`'s `dir`, as `hwo handoff check` validates it;
/// `None` when absent. Shared with the gates so both report the same errors.
pub fn read(stage: Stage, dir: &Path, id: u64) -> Result<Option<Value>, Outcome> {
    validated(stage, dir, id).map_err(|(outcome, _fields)| outcome)
}

/// `read`'s and `check`'s shared file read, parse and validate: the value, or the
/// `check`-invalid `Outcome` alongside the failing field paths to log (empty for a
/// file that is not JSON; `None` for an unreadable file, an environment failure).
type Failure = (Outcome, Option<Vec<String>>);
fn validated(stage: Stage, dir: &Path, id: u64) -> Result<Option<Value>, Failure> {
    let path = dir.join(stage.file());
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            let error = format!("cannot read {}: {e}", path.display());
            let hint = "check permissions on the session dir";
            return Err((Outcome::fail(Code::Unavailable, error, hint), None));
        }
    };
    let (reason, fields) = match serde_json::from_str(&text) {
        Ok(value) => match validate(stage, &value) {
            Ok(_) => return Ok(Some(value)),
            Err(errors) => (join_errors(&errors), paths(&errors)),
        },
        Err(e) => (format!("file is not JSON: {e}"), Vec::new()),
    };
    let reason = format!("{}: {reason}", path.display());
    Err((invalid(stage, "check", id, &reason), Some(fields)))
}

/// The failing field paths of `validate`'s errors, in order.
fn paths(errors: &[(String, String)]) -> Vec<String> {
    errors.iter().map(|(path, _)| path.clone()).collect()
}

/// A required `stage` handoff absent at `path`: exit 2 with a re-spawn hint.
pub fn missing(path: &Path, stage: Stage) -> Outcome {
    let hint = format!(
        "{} not found; re-spawn {} to write it",
        path.display(),
        stage.author()
    );
    Outcome::fail(Code::Invalid, "missing", hint)
}

fn report(path: &Path, stage: Stage) -> Outcome {
    Outcome::Report(
        Code::Ok,
        json!({ "path": path.display().to_string(), "stage": stage.name() }),
    )
}

pub fn run(args: Args) -> Outcome {
    match args.verb {
        Verb::Write { stage, session } => write(stage, session),
        Verb::Check { stage, session } => check(stage, session),
        Verb::Schema { stage } => Outcome::Report(Code::Ok, schema(stage)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Smallest body each stage accepts; the plan has no `complexity` (simple).
    fn minimal(stage: Stage) -> Value {
        match stage {
            Stage::Progress => json!({
                "session_id": "1", "phases": {"SETUP": "done", "RESEARCH": "skipped"},
                "next_step": "plan", "relay_count": 0, "relay_ready": false
            }),
            Stage::Scout => json!({
                "recommendation": "a", "conventions": [], "file_structure_summary": "s",
                "premise": {
                    "need": {"verdict": "sound", "outcome": "o", "evidence": ["a.rs:1"], "consumer": "c"},
                    "now": {"verdict": "ready", "preconditions": []}
                },
                "existing_coverage": []
            }),
            Stage::Guard => json!({
                "recommendation": "a", "risk_analysis": [], "warnings": [],
                "issue_risk": {"outcome_alternative": "none found"},
                "implementation_constraints": [], "guard_test_gaps": []
            }),
            Stage::Plan => {
                json!({"session_id": "1", "worktree": "/w", "branch": "b", "overview": "o"})
            }
            Stage::Build => json!({"summary": "done", "files_changed": ["a.rs"],
                "test_results": {"passed": 1, "failed": 0, "skipped": 0}, "x": {"y": null}}),
            Stage::Check => json!({"verdict": "pass", "notes": "n", "issues": [], "pr_url": null}),
        }
    }

    #[test]
    fn every_stage_accepts_its_minimal_body_unchanged() {
        for stage in Stage::value_variants() {
            // Arrange
            let input = minimal(*stage);

            // Act
            let out = validate(*stage, &input);

            // Assert
            assert_eq!(out, Ok(input), "{}", stage.name());
        }
    }

    /// A stage, how to break its minimal body, and the error's expected start.
    type BrokenCase = (Stage, fn(&mut Value), &'static str);

    #[test]
    fn every_stage_names_the_failing_field_path() {
        // Arrange
        let cases: [BrokenCase; 6] = [
            (
                Stage::Progress,
                |v| v["phases"]["SHIP"] = json!("done"),
                "phases.SHIP: unknown field `SHIP`",
            ),
            (
                Stage::Scout,
                |v| v["premise"]["need"] = json!({"verdict": "sound"}),
                "premise.need.outcome: missing",
            ),
            (
                Stage::Guard,
                |v| v["issue_risk"] = json!({}),
                "issue_risk.outcome_alternative: missing",
            ),
            (
                Stage::Plan,
                |v| v["complexity"] = json!("medium"),
                "complexity: unknown variant `medium`",
            ),
            (
                Stage::Build,
                |v| v["summary"] = json!(3),
                "summary: invalid type: integer `3`, expected a string",
            ),
            (
                Stage::Check,
                |v| v["verdict"] = json!("PASS (medium tier)"),
                "verdict: unknown variant `PASS (medium tier)`",
            ),
        ];
        for (stage, break_it, expected) in cases {
            let mut input = minimal(stage);
            break_it(&mut input);

            // Act
            let err = join_errors(&validate(stage, &input).unwrap_err());

            // Assert
            assert!(err.starts_with(expected), "{}: {err}", stage.name());
        }
    }

    #[test]
    fn only_the_first_of_several_broken_fields_is_reported() {
        // Arrange
        let mut input = minimal(Stage::Scout);
        input["conventions"] = json!("x");
        input["premise"]["need"]["evidence"] = json!("a.rs:1");
        input["premise"].as_object_mut().unwrap().remove("now");

        // Act
        let err = join_errors(&validate(Stage::Scout, &input).unwrap_err());

        // Assert: `conventions` sorts first among the broken fields; deserializing
        // stops there, so `premise.now` and `premise.need.evidence` never surface.
        assert_eq!(
            err,
            "conventions: invalid type: string \"x\", expected a sequence"
        );
    }

    #[test]
    fn full_plan_lists_every_missing_full_key() {
        // Arrange
        let mut input = minimal(Stage::Plan);
        input["complexity"] = json!("full");
        input["steps"] = json!([{"do": "x"}]);

        // Act
        let err = join_errors(&validate(Stage::Plan, &input).unwrap_err());

        // Assert
        assert!(
            err.starts_with("steps[0]: invalid type: map, expected a string"),
            "{err}"
        );
        for key in PLAN_FULL_KEYS.iter().filter(|k| **k != "steps") {
            assert!(err.contains(&format!("{key}: missing")), "{key}: {err}");
        }
    }

    #[test]
    fn full_plan_with_every_full_key_passes() {
        // Arrange
        let mut input = minimal(Stage::Plan);
        input["complexity"] = json!("full");
        for key in PLAN_FULL_KEYS {
            input[key] = match key {
                "test_strategy" | "tooling" => json!({}),
                "line_budget" => json!({ "total_max": 500, "test_ratio_max": 1.5 }),
                "commit_message" | "recommended_approach" => json!("s"),
                _ => json!([]),
            };
        }

        // Act
        let out = validate(Stage::Plan, &input);

        // Assert
        assert_eq!(out, Ok(input));
    }

    #[test]
    fn uppercase_check_verdicts_normalize_to_the_enum_value() {
        for (prose, value) in [
            ("PASS", "pass"),
            ("PASS WITH NOTES", "pass_with_notes"),
            ("FAIL", "fail"),
        ] {
            // Arrange
            let mut input = minimal(Stage::Check);
            input["verdict"] = json!(prose);
            if value == "fail" {
                input["retry_instructions"] = json!("redo the failed check");
            }

            // Act
            let out = validate(Stage::Check, &input).unwrap();

            // Assert
            assert_eq!(out["verdict"], value);
        }
    }

    #[test]
    fn non_object_body_is_invalid() {
        for (stage, body) in [
            (Stage::Progress, json!(1)),
            (Stage::Build, json!(["1", "summary", ["f"], [1, 0, 0]])),
        ] {
            // Act
            let err = join_errors(&validate(stage, &body).unwrap_err());

            // Assert
            assert_eq!(err, "top level: expected a JSON object");
        }
    }

    #[test]
    fn a_bad_external_fact_names_its_entry() {
        // Arrange
        let cases = [
            (
                json!({"kind": "api", "value": "", "source": "issue"}),
                "external_facts[0].value: empty string",
            ),
            (
                json!({"kind": "api", "value": "x", "source": "docs"}),
                "external_facts[0].source: unknown variant `docs`",
            ),
            (
                json!({"kind": "api", "value": "x", "source": {"issue": null}}),
                "external_facts[0].source: invalid type: map",
            ),
            (json!("str"), "external_facts[0]: expected a JSON object"),
            (
                json!(["api", "x", "issue"]),
                "external_facts[0]: expected a JSON object",
            ),
        ];
        for (fact, expected) in cases {
            let mut input = minimal(Stage::Plan);
            input["external_facts"] = json!([fact]);

            // Act
            let err = join_errors(&validate(Stage::Plan, &input).unwrap_err());

            // Assert
            assert!(err.starts_with(expected), "{fact}: {err}");
        }
    }

    #[test]
    fn a_fact_of_any_kind_with_undeclared_fields_passes() {
        // Arrange
        let mut input = minimal(Stage::Plan);
        input["external_facts"] =
            json!([{"kind": "anything", "value": "x", "source": "grounded", "extra": 1}]);

        // Act
        let out = validate(Stage::Plan, &input);

        // Assert
        assert_eq!(out, Ok(input));
    }

    #[test]
    fn a_non_object_fact_keeps_the_missing_full_keys() {
        // Arrange
        let mut input = minimal(Stage::Plan);
        input["complexity"] = json!("full");
        input["external_facts"] = json!(["str"]);

        // Act
        let err = join_errors(&validate(Stage::Plan, &input).unwrap_err());

        // Assert
        assert!(err.starts_with("external_facts[0]: "), "{err}");
        for key in PLAN_FULL_KEYS.iter().filter(|k| **k != "external_facts") {
            assert!(err.contains(&format!("{key}: missing")), "{key}: {err}");
        }
    }

    #[test]
    fn compact_keeps_order_nulls_and_string_whitespace() {
        // Arrange
        let text = "{\n  \"z\": null,\n  \"a\": \"x \\\" y\",\n  \"verdict\": \"PASS\"\n}\n";

        // Act
        let out = compact(text, Some(&json!("pass")));

        // Assert
        assert_eq!(out, r#"{"z":null,"a":"x \" y","verdict":"pass"}"#);
    }

    #[test]
    fn compact_leaves_nested_verdicts_alone() {
        // Arrange
        let text = r#"{"checks": [{"verdict": "PASS"}], "verdict": "FAIL"}"#;

        // Act
        let out = compact(text, Some(&json!("fail")));

        // Assert
        assert_eq!(out, r#"{"checks":[{"verdict":"PASS"}],"verdict":"fail"}"#);
    }

    /// A stage, how to drop one of its consumer-read required fields, and the
    /// error's expected start.
    type MissingCase = (Stage, fn(&mut Value), &'static str);

    #[test]
    fn missing_consumer_read_fields_name_themselves() {
        // Arrange: a `fail` check body without `retry_instructions`.
        let drop: [MissingCase; 4] = [
            (
                Stage::Scout,
                |v: &mut Value| {
                    v.as_object_mut().unwrap().remove("existing_coverage");
                },
                "existing_coverage: missing",
            ),
            (
                Stage::Guard,
                |v: &mut Value| {
                    v.as_object_mut()
                        .unwrap()
                        .remove("implementation_constraints");
                },
                "implementation_constraints: missing",
            ),
            (
                Stage::Guard,
                |v: &mut Value| {
                    v.as_object_mut().unwrap().remove("guard_test_gaps");
                },
                "guard_test_gaps: missing",
            ),
            (
                Stage::Check,
                |v: &mut Value| {
                    v["verdict"] = json!("fail");
                },
                "retry_instructions: missing",
            ),
        ];
        for (stage, break_it, expected) in drop {
            let mut input = minimal(stage);
            break_it(&mut input);

            // Act
            let err = join_errors(&validate(stage, &input).unwrap_err());

            // Assert
            assert!(err.starts_with(expected), "{}: {err}", stage.name());
        }
    }

    #[test]
    fn a_fail_check_requires_a_non_empty_retry_instruction() {
        // Arrange: the minimal check body passes (verdict `pass`, no retry_instructions).
        let input = minimal(Stage::Check);

        // Act / Assert
        assert_eq!(validate(Stage::Check, &input), Ok(input.clone()));

        // Arrange: the same body with verdict `fail` and the field absent, null, blank.
        let mut fail = minimal(Stage::Check);
        fail["verdict"] = json!("fail");
        let mut blank = fail.clone();
        blank["retry_instructions"] = json!(null);
        let mut whitespace = fail.clone();
        whitespace["retry_instructions"] = json!("   ");

        // Act / Assert: each names the field.
        for body in [&fail, &blank, &whitespace] {
            let err = join_errors(&validate(Stage::Check, body).unwrap_err());
            assert!(err.starts_with("retry_instructions: missing"), "{err}");
        }

        // Arrange: an actionable instruction.
        let mut actionable = fail;
        actionable["retry_instructions"] = json!("add the missing regression test");

        // Act / Assert
        assert_eq!(validate(Stage::Check, &actionable), Ok(actionable));
    }

    #[test]
    fn optional_consumer_fields_accept_their_documented_shapes() {
        // Arrange: each stage's minimal body plus every optional field filled in.
        let mut scout = minimal(Stage::Scout);
        scout["session_id"] = json!("1798126580");
        scout["relevant_files"] = json!([{"path": "a.rs", "line_range": "1-2", "role": "r"}]);
        scout["patterns"] = json!(["helpers nested in generators"]);
        scout["approaches"] = json!([{
            "name": "n", "description": "d", "pros": [], "cons": [],
            "complexity": "low", "files_touched": []
        }]);

        let mut guard = minimal(Stage::Guard);
        guard["session_id"] = json!("1798126580");
        guard["scout_verification"] = json!([{"check": "c", "result": "r"}]);
        guard["risk_analysis"] = json!([{
            "approach_name": "a", "risk_level": "low", "breaking_changes": "none",
            "blast_radius": "one module", "dependency_risk": "none", "test_gaps": [],
            "rollback_difficulty": "easy", "edge_cases": []
        }]);
        guard["safety_ranking"] = json!("1");
        guard["issue_risk"]["evidence"] = json!(["a.rs:1"]);
        guard["implementation_constraints"] = json!(["keep the helper pure"]);
        guard["guard_test_gaps"] = json!([{
            "function": "f", "predicate": "p", "tag": "edge_case"
        }]);

        let mut build = minimal(Stage::Build);
        build["session_id"] = json!("1798126580");

        let mut check = minimal(Stage::Check);
        check["session_id"] = json!("1798126580");
        check["timestamp"] = json!("2026-12-26T10:00:00Z");
        check["branch"] = json!("feat/x");
        check["plan_requirements"] = json!(["regression test"]);
        check["checks"] = json!([{"name": "tests", "status": "pass", "notes": "n"}]);
        check["constraints_verified"] = json!([{"constraint": "c", "status": "ok", "notes": "n"}]);
        check["security_summary"] = json!({"critical": 0, "high": 0, "medium": 0, "low": 0});
        check["security_findings"] = json!([{
            "severity": "low", "pattern_id": "p", "description": "d",
            "file_path": "a.rs", "line_number": 1
        }]);
        check["line_count"] = json!({
            "code_lines": 1, "test_lines": 2, "total_lines": 3,
            "budget_total_max": 50, "test_ratio": 0.5, "budget_test_ratio_max": 0.4,
            "status": "ok"
        });
        check["retry_instructions"] = json!(null);

        let cases = [
            (Stage::Scout, scout),
            (Stage::Guard, guard),
            (Stage::Build, build),
            (Stage::Check, check),
        ];

        // Act / Assert
        for (stage, body) in cases {
            assert_eq!(validate(stage, &body), Ok(body), "{}", stage.name());
        }
    }

    #[test]
    fn check_schema_requires_retry_instructions_on_fail() {
        // Arrange / Act
        let check = schema(Stage::Check);

        // Assert
        assert_eq!(check["if"]["properties"]["verdict"]["const"], json!("fail"));
        assert_eq!(check["if"]["required"], json!(["verdict"]));
        assert_eq!(check["then"]["required"], json!(["retry_instructions"]));
        assert_eq!(
            check["then"]["properties"]["retry_instructions"],
            json!({"type": "string", "minLength": 1})
        );
        assert!(
            !check["required"]
                .as_array()
                .unwrap()
                .contains(&json!("retry_instructions"))
        );
    }

    #[test]
    fn schema_lists_the_consumer_read_fields() {
        // Arrange
        let cases = [
            (
                Stage::Scout,
                &[
                    "session_id",
                    "relevant_files",
                    "patterns",
                    "approaches",
                    "existing_coverage",
                ][..],
            ),
            (
                Stage::Guard,
                &[
                    "session_id",
                    "scout_verification",
                    "safety_ranking",
                    "implementation_constraints",
                    "guard_test_gaps",
                ][..],
            ),
            (Stage::Build, &["session_id"][..]),
            (
                Stage::Check,
                &[
                    "session_id",
                    "timestamp",
                    "branch",
                    "plan_requirements",
                    "checks",
                    "constraints_verified",
                    "security_summary",
                    "security_findings",
                    "line_count",
                    "retry_instructions",
                ][..],
            ),
        ];

        // Act / Assert
        for (stage, fields) in cases {
            let schema = schema(stage);
            for field in fields {
                assert!(
                    schema["properties"].get(field).is_some(),
                    "{}: {field}",
                    stage.name()
                );
            }
        }
        assert!(
            schema(Stage::Guard)["$defs"]["IssueRisk"]["properties"]["evidence"].is_object(),
            "issue_risk.evidence described"
        );
    }

    #[test]
    fn every_schema_field_has_a_plain_description() {
        for stage in Stage::value_variants() {
            // Arrange
            let schema = schema(*stage);
            let defs = schema["$defs"]
                .as_object()
                .into_iter()
                .flat_map(|d| d.values());

            // Act
            let fields: Vec<&Value> = std::iter::once(&schema)
                .chain(defs)
                .filter_map(|s| s["properties"].as_object())
                .flat_map(|p| p.values())
                .collect();

            // Assert
            assert!(!fields.is_empty());
            for field in fields {
                let text = field["description"].as_str().unwrap_or_default();
                assert!(
                    !text.is_empty() && !text.contains(['`', '[']),
                    "{}: {field}",
                    stage.name()
                );
            }
        }
    }

    #[test]
    fn schemas_drop_keys_the_validator_ignores() {
        for stage in Stage::value_variants() {
            // Arrange / Act
            let text = schema(*stage).to_string();

            // Assert
            for key in [r#""title""#, r#""format""#, r#""default""#, ":true"] {
                assert!(!text.contains(key), "{}: {key}", stage.name());
            }
        }
    }

    #[test]
    fn plan_schema_matches_the_validator() {
        // Arrange / Act
        let plan = schema(Stage::Plan);

        // Assert
        assert_eq!(
            plan["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        assert_eq!(
            plan["properties"]["steps"],
            json!({
                "description": "Ordered implementation steps.",
                "type": "array",
                "items": {"type": "string"}
            })
        );
        assert_eq!(
            plan["required"],
            json!(["session_id", "worktree", "branch", "overview"])
        );
        assert_eq!(plan["if"]["required"], json!(["complexity"]));
        assert_eq!(plan["then"]["required"], json!(PLAN_FULL_KEYS));
        let fact = &plan["$defs"]["Fact"];
        assert_eq!(fact["required"], json!(["kind", "value", "source"]));
        assert_eq!(fact["properties"]["value"]["minLength"], 1);
        assert_eq!(
            plan["$defs"]["FactSource"]["enum"],
            json!(["issue", "grounded"])
        );
    }
}

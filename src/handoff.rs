// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo handoff`: stage schemas (schemars), validation, atomic write (SPEC §5).
//!
//! Each stage type declares only the fields consumers read; other fields pass
//! through, and `write` stores the input itself, compacted.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use clap::{Subcommand, ValueEnum};
use schemars::schema_for;
use serde_json::{Map, Value, json};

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
        /// Session id; inferred inside `.worktrees/<id>`
        #[arg(long)]
        session: Option<u64>,
    },
    /// Validate a handoff file an agent wrote directly
    #[command(after_help = "Example: hwo handoff check plan --session 1766100000")]
    Check {
        stage: Stage,
        /// Session id; inferred inside `.worktrees/<id>`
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

/// Stage types: they only describe the JSON (through schemars); `validate`
/// checks a body against the generated schema, so fields are never read.
#[allow(dead_code)]
mod types {
    use schemars::JsonSchema;
    use serde_json::{Map, Value};

    #[derive(Default, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum PhaseStatus {
        #[default]
        Pending,
        InProgress,
        Done,
        Skipped,
    }

    #[derive(Default, JsonSchema)]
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
    #[derive(JsonSchema)]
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

    #[derive(JsonSchema)]
    #[serde(rename_all = "lowercase")]
    pub enum NeedVerdict {
        Sound,
        Diverges,
        Falsified,
    }

    #[derive(JsonSchema)]
    #[serde(rename_all = "lowercase")]
    pub enum NowVerdict {
        Ready,
        Blocked,
    }

    #[derive(JsonSchema)]
    pub struct Need {
        /// Verdict on the need.
        verdict: NeedVerdict,
        /// One-sentence outcome, distinct from the issue's mechanism.
        outcome: String,
        /// File:line or issue references backing the verdict.
        evidence: Vec<String>,
        /// Who or what consumes the outcome; unstated fails the premise gate.
        consumer: String,
    }

    #[derive(JsonSchema)]
    pub struct Now {
        /// Verdict on readiness.
        verdict: NowVerdict,
        /// Repo facts the issue assumes, each marked verified or unverified.
        preconditions: Vec<String>,
    }

    #[derive(JsonSchema)]
    pub struct Premise {
        /// Is the need real.
        need: Need,
        /// Can the change land now.
        now: Now,
    }

    /// 01a-research-scout.json, written by coder-scout.
    #[derive(JsonSchema)]
    pub struct Scout {
        /// Chosen approach and why.
        recommendation: String,
        /// Conventions the change must follow.
        conventions: Vec<Value>,
        /// One paragraph on the repo layout.
        file_structure_summary: String,
        /// Premise verdicts for the premise gate.
        premise: Premise,
    }

    #[derive(JsonSchema)]
    pub struct IssueRisk {
        /// Better mechanism or outcome the issue forecloses, or none found.
        outcome_alternative: String,
    }

    /// 01b-research-guard.json, written by coder-guard.
    #[derive(JsonSchema)]
    pub struct Guard {
        /// Chosen approach and why.
        recommendation: String,
        /// Risk assessment per approach.
        risk_analysis: Vec<Value>,
        /// Critical warnings for the plan.
        warnings: Vec<Value>,
        /// Risk in the issue's own ask.
        issue_risk: IssueRisk,
    }

    #[derive(JsonSchema)]
    #[serde(rename_all = "lowercase")]
    pub enum Complexity {
        Simple,
        Medium,
        Complex,
    }

    #[derive(JsonSchema)]
    pub struct LineBudget {
        /// Maximum changed lines, tests included.
        total_max: u64,
    }

    /// 02-plan.json, written by the orchestrator; the simple tier writes the first four fields only.
    #[derive(JsonSchema)]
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
        complexity: Complexity,
        /// Files to touch, each with path and line_range.
        files: Vec<Value>,
        /// Pages or routes to screenshot; empty for non-UI changes.
        visual: Vec<String>,
        /// Ordered implementation steps.
        steps: Vec<String>,
        /// Must and must-not rules for the build.
        implementation_constraints: Vec<String>,
        /// Test behaviors and existing coverage.
        test_strategy: Map<String, Value>,
        /// Risks carried over from the guard analysis.
        risks: Vec<String>,
        /// External facts with kind, value and source.
        external_facts: Vec<Value>,
        /// Language, test command, linter and formatter.
        tooling: Map<String, Value>,
        /// Line budget for the change.
        line_budget: LineBudget,
        /// Conventional commit subject.
        commit_message: String,
        /// Chosen approach, reasoned from scout and guard.
        recommended_approach: String,
    }

    /// 03-build.json, written by coder-build.
    #[derive(JsonSchema)]
    pub struct Build {
        /// Brief description of the change.
        summary: String,
        /// Files BUILD changed; CHECK stages exactly these.
        files_changed: Vec<String>,
        /// Test counts CHECK reads.
        test_results: TestResults,
    }

    #[derive(JsonSchema)]
    pub struct TestResults {
        /// Tests that passed.
        passed: u64,
        /// Tests that failed.
        failed: u64,
        /// Tests skipped or ignored.
        skipped: u64,
    }

    #[derive(JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum CheckVerdict {
        Pass,
        PassWithNotes,
        Fail,
    }

    /// 04-validation.json, written by coder-check.
    #[derive(JsonSchema)]
    pub struct Validation {
        /// Overall verdict; PASS, PASS WITH NOTES and FAIL are stored lowercase.
        verdict: CheckVerdict,
        /// Summary of the validation.
        notes: String,
        /// Issues found; empty on a clean pass.
        issues: Vec<Value>,
        /// Pull request URL, null before one exists.
        pr_url: Option<String>,
    }
}

/// Plan keys required when `complexity` is `medium` or `complex`.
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

/// JSON Schema (2020-12) for a stage; `validate` checks bodies against it.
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
        // The simple tier writes the first four fields; medium and complex require the rest.
        schema["required"] = json!(["session_id", "worktree", "branch", "overview"]);
        schema["if"] = json!({
            "properties": {"complexity": {"enum": ["medium", "complex"]}},
            "required": ["complexity"],
        });
        schema["then"] = json!({ "required": PLAN_FULL_KEYS });
    }
    schema
}

/// Drops keys the validator ignores (`title`, `format`, `items: true`,
/// `additionalProperties: true`), so delegates read fewer tokens.
fn strip(schema: &mut Value) {
    if let Some(map) = schema.as_object_mut() {
        map.retain(|k, v| !(k == "title" || k == "format" || *v == true));
        map.values_mut().for_each(strip);
    }
}

/// Validate a handoff body; returns it with a check verdict normalized, or
/// every failing field as a `(path, reason)` pair.
pub fn validate(stage: Stage, value: &Value) -> Result<Value, Vec<(String, String)>> {
    let mut value = value.clone();
    if stage == Stage::Check {
        normalize_verdict(&mut value);
    }
    let schema = schema(stage);
    let mut errors = Vec::new();
    check_value(&schema, &schema, &value, "", &mut errors);
    if errors.is_empty() {
        Ok(value)
    } else {
        Err(errors)
    }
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

/// Push `path: reason` for each way `value` breaks `schema`, covering the
/// keywords schemars emits for the stage types plus the plan's `if`/`then`.
fn check_value(
    root: &Value,
    schema: &Value,
    value: &Value,
    path: &str,
    errors: &mut Vec<(String, String)>,
) {
    if let Some(name) = schema["$ref"]
        .as_str()
        .and_then(|r| r.strip_prefix("#/$defs/"))
    {
        return check_value(root, &root["$defs"][name], value, path, errors);
    }
    let at = if path.is_empty() { "top level" } else { path };
    if let Some(mismatch) = type_mismatch(schema, value) {
        errors.push((at.to_string(), mismatch));
        return;
    }
    if let Some(allowed) = schema["enum"].as_array()
        && !allowed.contains(value)
    {
        let allowed: Vec<String> = allowed.iter().map(Value::to_string).collect();
        let allowed = allowed.join(", ");
        errors.push((
            at.to_string(),
            format!("expected one of {allowed}, got {value}"),
        ));
    }
    if let (Some(min), Some(n)) = (schema["minimum"].as_f64(), value.as_f64())
        && n < min
    {
        errors.push((
            at.to_string(),
            format!("{value} is below the minimum {min}"),
        ));
    }
    if let (Some(items), Some(array)) = (schema.get("items"), value.as_array()) {
        for (i, item) in array.iter().enumerate() {
            check_value(root, items, item, &format!("{path}[{i}]"), errors);
        }
    }
    if let Some(object) = value.as_object() {
        check_object(root, schema, object, path, errors);
    }
    if let (Some(cond), Some(then)) = (schema.get("if"), schema.get("then")) {
        let mut probe = Vec::new();
        check_value(root, cond, value, path, &mut probe);
        if probe.is_empty() {
            check_value(root, then, value, path, errors);
        }
    }
}

/// Required, declared and (when `additionalProperties` is false) unknown keys.
fn check_object(
    root: &Value,
    schema: &Value,
    object: &Map<String, Value>,
    path: &str,
    errors: &mut Vec<(String, String)>,
) {
    let at = |key: &str| {
        if path.is_empty() {
            key.to_string()
        } else {
            format!("{path}.{key}")
        }
    };
    let required = schema["required"].as_array().into_iter().flatten();
    for key in required.filter_map(Value::as_str) {
        if !object.contains_key(key) {
            errors.push((at(key), "missing".to_string()));
        }
    }
    let properties = schema["properties"].as_object();
    for (key, item) in object {
        match properties.and_then(|p| p.get(key)) {
            Some(sub) => check_value(root, sub, item, &at(key), errors),
            None if schema["additionalProperties"] == false => {
                let known: Vec<&str> = properties
                    .into_iter()
                    .flat_map(|p| p.keys())
                    .map(String::as_str)
                    .collect();
                errors.push((
                    at(key),
                    format!("unknown key, expected one of {}", known.join(", ")),
                ));
            }
            None => {}
        }
    }
}

/// `expected <types>, got <type>` when `value` has none of the schema's types.
fn type_mismatch(schema: &Value, value: &Value) -> Option<String> {
    let types: Vec<&str> = match &schema["type"] {
        Value::String(t) => vec![t],
        Value::Array(ts) => ts.iter().filter_map(Value::as_str).collect(),
        _ => return None,
    };
    let actual = type_of(value);
    let fits = |t: &&str| *t == actual || (*t == "number" && value.is_number());
    (!types.iter().any(fits)).then(|| format!("expected {}, got {actual}", types.join(" or ")))
}

/// JSON Schema type name of `value`.
fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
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

/// One decision-log row per `handoff check` or `handoff write` call, naming the fields
/// the stderr hint names when invalid; any log failure is swallowed so stdout, stderr
/// and the exit code of the handoff command stay unchanged.
fn log_handoff(repo: &session::Repo, stage: Stage, id: u64, ok: bool, fields: &[String]) {
    let row = json!({
        "stage": "handoff",
        "session": id.to_string(),
        "handoff": stage.name(),
        "ok": ok,
        "fields": fields,
    });
    let _ = log::append(row, Some(repo));
}

/// `invalid` naming every failure and the exact rerun command.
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
            log_handoff(&repo, stage, id, false, &[]);
            return invalid(stage, "write", id, &format!("stdin is not JSON: {e}"));
        }
    };
    let valid = match validate(stage, &value) {
        Ok(valid) => valid,
        Err(errors) => {
            log_handoff(&repo, stage, id, false, &paths(&errors));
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
    log_handoff(&repo, stage, id, true, &[]);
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
            log_handoff(&repo, stage, id, true, &[]);
            report(&path, stage)
        }
        Ok(None) => {
            log_handoff(&repo, stage, id, false, &[]);
            missing(&path, stage)
        }
        Err((outcome, fields)) => {
            if let Some(fields) = fields {
                log_handoff(&repo, stage, id, false, &fields);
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
                }
            }),
            Stage::Guard => json!({
                "recommendation": "a", "risk_analysis": [], "warnings": [],
                "issue_risk": {"outcome_alternative": "none found"}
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
                "phases.SHIP: unknown key",
            ),
            (
                Stage::Scout,
                |v| v["premise"]["need"] = json!({"verdict": "sound"}),
                "premise.need.outcome: missing; premise.need.evidence: missing; premise.need.consumer: missing",
            ),
            (
                Stage::Guard,
                |v| v["issue_risk"] = json!({}),
                "issue_risk.outcome_alternative: missing",
            ),
            (
                Stage::Plan,
                |v| v["complexity"] = json!("tiny"),
                "complexity: expected one of",
            ),
            (
                Stage::Build,
                |v| v["summary"] = json!(3),
                "summary: expected string, got integer",
            ),
            (
                Stage::Check,
                |v| v["verdict"] = json!("PASS (medium tier)"),
                "verdict: expected one of",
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
    fn every_failure_is_listed_in_one_error() {
        // Arrange
        let mut input = minimal(Stage::Scout);
        input["conventions"] = json!("x");
        input["premise"]["need"]["evidence"] = json!("a.rs:1");
        input["premise"].as_object_mut().unwrap().remove("now");

        // Act
        let err = join_errors(&validate(Stage::Scout, &input).unwrap_err());

        // Assert
        assert_eq!(
            err,
            "conventions: expected array, got string; premise.now: missing; \
             premise.need.evidence: expected array, got string"
        );
    }

    #[test]
    fn medium_plan_lists_every_missing_full_key() {
        // Arrange
        let mut input = minimal(Stage::Plan);
        input["complexity"] = json!("medium");
        input["steps"] = json!([{"do": "x"}]);

        // Act
        let err = join_errors(&validate(Stage::Plan, &input).unwrap_err());

        // Assert
        assert!(
            err.starts_with("steps[0]: expected string, got object"),
            "{err}"
        );
        for key in PLAN_FULL_KEYS.iter().filter(|k| **k != "steps") {
            assert!(err.contains(&format!("{key}: missing")), "{key}: {err}");
        }
    }

    #[test]
    fn complex_plan_with_every_full_key_passes() {
        // Arrange
        let mut input = minimal(Stage::Plan);
        input["complexity"] = json!("complex");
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

            // Act
            let out = validate(Stage::Check, &input).unwrap();

            // Assert
            assert_eq!(out["verdict"], value);
        }
    }

    #[test]
    fn non_object_body_is_invalid() {
        // Arrange / Act
        let err = join_errors(&validate(Stage::Progress, &json!([1])).unwrap_err());

        // Assert
        assert_eq!(err, "top level: expected object, got array");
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
            for key in [r#""title""#, r#""format""#, ":true"] {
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
    }
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo handoff`: stage structs (serde + schemars), atomic write (SPEC §5).
//!
//! Each stage struct types only the fields consumers read; every other field
//! lands in the flattened `extra` map, so a write keeps it.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::{fs, io};

use clap::{Subcommand, ValueEnum};
use schemars::{JsonSchema, schema_for};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{Code, Outcome, session};

type Extra = Map<String, Value>;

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
    fn name(self) -> &'static str {
        match self {
            Stage::Progress => "progress",
            Stage::Scout => "scout",
            Stage::Guard => "guard",
            Stage::Plan => "plan",
            Stage::Build => "build",
            Stage::Check => "check",
        }
    }

    fn file(self) -> &'static str {
        match self {
            Stage::Progress => "00-progress.json",
            Stage::Scout => "01a-research-scout.json",
            Stage::Guard => "01b-research-guard.json",
            Stage::Plan => "02-plan.json",
            Stage::Build => "03-build.json",
            Stage::Check => "04-validation.json",
        }
    }

    fn author(self) -> &'static str {
        match self {
            Stage::Progress | Stage::Plan => "the orchestrator",
            Stage::Scout => "coder-scout",
            Stage::Guard => "coder-guard",
            Stage::Build => "coder-build",
            Stage::Check => "coder-check",
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum PhaseStatus {
    Pending,
    InProgress,
    Done,
}

/// `00-progress.json`, read by successor orchestrators and coder-relay.
#[derive(Deserialize, Serialize, JsonSchema)]
struct Progress {
    session_id: String,
    phases: BTreeMap<String, PhaseStatus>,
    next_step: String,
    relay_count: u32,
    relay_ready: bool,
    #[serde(flatten)]
    extra: Extra,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum NeedVerdict {
    Sound,
    Diverges,
    Falsified,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum NowVerdict {
    Ready,
    Blocked,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Verdict<V> {
    verdict: V,
    #[serde(flatten)]
    extra: Extra,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Premise {
    need: Verdict<NeedVerdict>,
    now: Verdict<NowVerdict>,
    #[serde(flatten)]
    extra: Extra,
}

/// `01a-research-scout.json`.
#[derive(Deserialize, Serialize, JsonSchema)]
struct Scout {
    recommendation: String,
    conventions: Vec<Value>,
    file_structure_summary: String,
    premise: Premise,
    #[serde(flatten)]
    extra: Extra,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct IssueRisk {
    outcome_alternative: String,
    #[serde(flatten)]
    extra: Extra,
}

/// `01b-research-guard.json`.
#[derive(Deserialize, Serialize, JsonSchema)]
struct Guard {
    recommendation: String,
    risk_analysis: Vec<Value>,
    warnings: Vec<Value>,
    issue_risk: IssueRisk,
    #[serde(flatten)]
    extra: Extra,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Complexity {
    Simple,
    Medium,
    Complex,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct LineBudget {
    total_max: u64,
    #[serde(flatten)]
    extra: Extra,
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

/// `02-plan.json`: five base keys; [`PLAN_FULL_KEYS`] unless `simple`.
#[derive(Deserialize, Serialize, JsonSchema)]
struct Plan {
    session_id: String,
    worktree: String,
    branch: String,
    overview: String,
    complexity: Complexity,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    visual: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    steps: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    implementation_constraints: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    test_strategy: Option<Extra>,
    #[serde(skip_serializing_if = "Option::is_none")]
    risks: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    external_facts: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tooling: Option<Extra>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line_budget: Option<LineBudget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recommended_approach: Option<String>,
    #[serde(flatten)]
    extra: Extra,
}

/// `03-build.json`.
#[derive(Deserialize, Serialize, JsonSchema)]
struct Build {
    summary: String,
    #[serde(flatten)]
    extra: Extra,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum CheckVerdict {
    Pass,
    PassWithNotes,
    Fail,
}

/// `04-validation.json`.
#[derive(Deserialize, Serialize, JsonSchema)]
struct Validation {
    verdict: CheckVerdict,
    notes: String,
    issues: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pr_url: Option<String>,
    #[serde(flatten)]
    extra: Extra,
}

/// Validate `value` as `T`; on error, name the top-level field at fault.
fn roundtrip<T: DeserializeOwned + Serialize>(value: &Value) -> Result<Value, String> {
    let err = match T::deserialize(value) {
        Ok(typed) => return serde_json::to_value(typed).map_err(|e| e.to_string()),
        Err(e) => e.to_string(),
    };
    if let Some(field) = err
        .strip_prefix("missing field `")
        .and_then(|rest| rest.strip_suffix('`'))
    {
        return Err(format!("field `{field}`: {err}"));
    }
    // A type error names no field: the culprit is the key whose removal cures it.
    let Value::Object(map) = value else {
        return Err(err);
    };
    for key in map.keys() {
        let mut probe = map.clone();
        probe.remove(key);
        match T::deserialize(&Value::Object(probe)) {
            Ok(_) => return Err(format!("field `{key}`: {err}")),
            Err(e) if e.to_string() == format!("missing field `{key}`") => {
                return Err(format!("field `{key}`: {err}"));
            }
            Err(_) => {}
        }
    }
    Err(err)
}

/// Validate a handoff body; returns the compact form to write.
pub fn validate(stage: Stage, value: &Value) -> Result<Value, String> {
    if !value.is_object() {
        return Err("expected a JSON object at the top level".to_string());
    }
    match stage {
        Stage::Progress => roundtrip::<Progress>(value),
        Stage::Scout => roundtrip::<Scout>(value),
        Stage::Guard => roundtrip::<Guard>(value),
        Stage::Build => roundtrip::<Build>(value),
        Stage::Check => roundtrip::<Validation>(value),
        Stage::Plan => {
            let out = roundtrip::<Plan>(value)?;
            if value["complexity"] != "simple"
                && let Some(key) = PLAN_FULL_KEYS
                    .iter()
                    .find(|k| value.get(**k).is_none_or(Value::is_null))
            {
                return Err(format!(
                    "field `{key}`: missing field `{key}` (required when complexity is {})",
                    value["complexity"]
                ));
            }
            Ok(out)
        }
    }
}

/// JSON Schema (2020-12) for a stage.
pub fn schema(stage: Stage) -> Value {
    let schema = match stage {
        Stage::Progress => schema_for!(Progress),
        Stage::Scout => schema_for!(Scout),
        Stage::Guard => schema_for!(Guard),
        Stage::Build => schema_for!(Build),
        Stage::Check => schema_for!(Validation),
        Stage::Plan => {
            let mut schema = schema_for!(Plan);
            schema.insert(
                "if".to_string(),
                json!({"properties": {"complexity": {"enum": ["medium", "complex"]}}}),
            );
            schema.insert("then".to_string(), json!({ "required": PLAN_FULL_KEYS }));
            schema
        }
    };
    schema.to_value()
}

/// Session dir from `--session` or the cwd (SPEC §3), created if absent.
fn session_dir(id: Option<u64>) -> Result<PathBuf, Outcome> {
    let (_, session) = session::resolve(id)?;
    fs::create_dir_all(&session.dir).map_err(|e| {
        fail(
            Code::Unavailable,
            format!("cannot create {}: {e}", session.dir.display()),
            "check permissions on the git common dir",
        )
    })?;
    Ok(session.dir)
}

fn fail(code: Code, error: impl Into<String>, hint: impl Into<String>) -> Outcome {
    Outcome::Fail {
        code,
        error: error.into(),
        hint: hint.into(),
    }
}

fn invalid(stage: Stage, verb: &str, reason: &str) -> Outcome {
    fail(
        Code::Invalid,
        "invalid",
        format!(
            "{reason}; fix it and rerun `hwo handoff {verb} {}`",
            stage.name()
        ),
    )
}

/// Write `body` to `path` through a temp file and `rename`.
fn write_atomic(path: &Path, body: &str) -> io::Result<()> {
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    fs::write(&tmp, body)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn write(stage: Stage, session: Option<u64>) -> Outcome {
    let dir = match session_dir(session) {
        Ok(dir) => dir,
        Err(outcome) => return outcome,
    };
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        return invalid(stage, "write", &format!("stdin is unreadable: {e}"));
    }
    let value: Value = match serde_json::from_str(&input) {
        Ok(value) => value,
        Err(e) => return invalid(stage, "write", &format!("stdin is not JSON: {e}")),
    };
    let body = match validate(stage, &value) {
        Ok(body) => body,
        Err(reason) => return invalid(stage, "write", &reason),
    };
    let path = dir.join(stage.file());
    if let Err(e) = write_atomic(&path, &body.to_string()) {
        return fail(
            Code::Unavailable,
            format!("cannot write {}: {e}", path.display()),
            "check permissions and free space in the session dir",
        );
    }
    report(&path, stage)
}

fn check(stage: Stage, session: Option<u64>) -> Outcome {
    let dir = match session_dir(session) {
        Ok(dir) => dir,
        Err(outcome) => return outcome,
    };
    let path = dir.join(stage.file());
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return fail(
                Code::Invalid,
                "missing",
                format!(
                    "{} not found; re-spawn {} to write it",
                    path.display(),
                    stage.author()
                ),
            );
        }
        Err(e) => {
            return fail(
                Code::Unavailable,
                format!("cannot read {}: {e}", path.display()),
                "check permissions on the session dir",
            );
        }
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(e) => return invalid(stage, "check", &format!("file is not JSON: {e}")),
    };
    match validate(stage, &value) {
        Ok(_) => report(&path, stage),
        Err(reason) => invalid(stage, "check", &reason),
    }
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

    fn simple_plan() -> Value {
        json!({
            "session_id": "1", "worktree": "/w", "branch": "b",
            "overview": "o", "complexity": "simple"
        })
    }

    #[test]
    fn unknown_fields_survive_validation() {
        // Arrange
        let input = json!({ "summary": "done", "files_changed": ["a.rs"], "x": { "y": 1 } });

        // Act
        let out = validate(Stage::Build, &input).unwrap();

        // Assert
        assert_eq!(out, input);
    }

    #[test]
    fn type_error_names_the_field() {
        // Arrange
        let input = json!({ "notes": "n", "issues": [], "verdict": "maybe" });

        // Act
        let err = validate(Stage::Check, &input).unwrap_err();

        // Assert
        assert!(err.starts_with("field `verdict`:"), "{err}");
    }

    #[test]
    fn missing_field_is_named() {
        // Arrange
        let input = json!({ "recommendation": "a", "risk_analysis": [], "warnings": [] });

        // Act
        let err = validate(Stage::Guard, &input).unwrap_err();

        // Assert
        assert_eq!(err, "field `issue_risk`: missing field `issue_risk`");
    }

    #[test]
    fn simple_plan_with_five_base_fields_passes() {
        // Arrange
        let input = simple_plan();

        // Act
        let out = validate(Stage::Plan, &input);

        // Assert
        assert_eq!(out, Ok(input));
    }

    #[test]
    fn complex_plan_missing_steps_fails() {
        // Arrange
        let mut input = simple_plan();
        input["complexity"] = json!("complex");
        for key in PLAN_FULL_KEYS.iter().filter(|k| **k != "steps") {
            input[*key] = match *key {
                "test_strategy" | "tooling" => json!({}),
                "line_budget" => json!({ "total_max": 500 }),
                "commit_message" | "recommended_approach" => json!("s"),
                _ => json!([]),
            };
        }

        // Act
        let err = validate(Stage::Plan, &input).unwrap_err();

        // Assert
        assert!(err.starts_with("field `steps`:"), "{err}");
    }

    #[test]
    fn non_object_body_is_invalid() {
        // Arrange / Act
        let err = validate(Stage::Progress, &json!([1])).unwrap_err();

        // Assert
        assert!(err.contains("JSON object"), "{err}");
    }

    #[test]
    fn schema_is_draft_2020_12_with_plan_condition() {
        // Arrange / Act
        let plan = schema(Stage::Plan);

        // Assert
        assert_eq!(
            plan["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        assert_eq!(plan["then"]["required"][2], "steps");
    }
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo handoff`: stage schemas (schemars), validation (SPEC §5).
//!
//! Each stage type declares the fields consumers read and the optional ones
//! agents write; others pass through.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use clap::{Subcommand, ValueEnum};
use serde_json::{Value, json};

use crate::{Code, Outcome, log, session};

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    verb: Verb,
}

#[derive(Subcommand)]
enum Verb {
    /// Validate a handoff file an agent wrote directly
    #[command(after_help = "Example: hwo handoff validate plan --session 1766100000")]
    Validate {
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
mod types;
mod validate;

use validate::{join_errors, schema, validate};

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

/// Why a failed `handoff validate` failed, on its decision-log row (SPEC §4).
const REASON_MISSING: &str = "missing";
const REASON_NOT_JSON: &str = "not_json";
const REASON_UNREADABLE: &str = "unreadable";

/// One decision-log row per `handoff validate` call, naming the fields the stderr
/// hint names when invalid; `reason` names why a failed call failed, only on its
/// row. Any log failure is swallowed so stdout, stderr and the exit code of the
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
fn invalid(stage: Stage, id: u64, reason: &str) -> Outcome {
    Outcome::fail(
        Code::Invalid,
        "invalid",
        format!(
            "{reason}; fix it and rerun `hwo handoff validate {} --session {id}`",
            stage.name()
        ),
    )
}

fn validate_file(stage: Stage, session: Option<u64>) -> Outcome {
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

/// The `stage` handoff in session `id`'s `dir`, as `hwo handoff validate` validates it;
/// `None` when absent. Shared with the gates so both report the same errors.
pub fn read(stage: Stage, dir: &Path, id: u64) -> Result<Option<Value>, Outcome> {
    validated(stage, dir, id).map_err(|(outcome, _fields)| outcome)
}

/// `read`'s and `validate_file`'s shared file read, parse and validate: the value,
/// or the `invalid` `Outcome` alongside the failing field paths to log (empty for a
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
            Ok(()) => return Ok(Some(value)),
            Err(errors) => (join_errors(&errors), paths(&errors)),
        },
        Err(e) => (format!("file is not JSON: {e}"), Vec::new()),
    };
    let reason = format!("{}: {reason}", path.display());
    Err((invalid(stage, id, &reason), Some(fields)))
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
        Verb::Validate { stage, session } => validate_file(stage, session),
        Verb::Schema { stage } => Outcome::Report(Code::Ok, schema(stage)),
    }
}

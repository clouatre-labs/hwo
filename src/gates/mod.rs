// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate`: pure `propose`, `questions`, `decide` per gate (SPEC §5);
//! the shared call, fallback, log and output live here.

mod citation;
mod plan;
mod premise;
mod tier;
mod visual;

use std::fs;
use std::io::ErrorKind;

use clap::Subcommand;
use serde_json::{Value, json};

use crate::clef::{self, Clef};
use crate::handoff::{self, Stage};
use crate::session::{self, Repo, Session};
use crate::{Code, Outcome, log};

#[derive(clap::Args)]
pub struct Args {
    /// Clef model; default: HWO_MODEL, else clef-2
    #[arg(long, global = true, value_parser = clef::MODELS)]
    model: Option<String>,
    /// Session id; inferred when the cwd is inside .worktrees/<id>
    #[arg(long, global = true)]
    session: Option<u64>,
    #[command(subcommand)]
    gate: Gate,
}

#[derive(Subcommand)]
enum Gate {
    /// Validate a proposed tier (simple, medium, complex) with one Clef call
    #[command(
        after_help = "Example: hwo gate tier --proposed medium --files 3 --lines 40 --issue 7"
    )]
    Tier(tier::Args),
    /// Validate the scout premise verdict (plus guard's issue_risk) before PLAN
    #[command(after_help = "Example: hwo gate premise --session 1766100000")]
    Premise,
    /// Check the plan's external facts against the issue snapshots, with one Clef call
    #[command(after_help = "Example: hwo gate plan --issue 10")]
    Plan(plan::Args),
    /// Check each plan.visual[] screenshot for layout defects, one Clef call per image
    #[command(after_help = "Example: hwo gate visual --session 1766100000")]
    Visual,
    /// Confirm or soften CHECK's mechanical citation verdict with one Clef call
    #[command(after_help = "Example: hwo gate citation --claims claims.json")]
    Citation(citation::Args),
}

/// Runs one `hwo gate`; an unknown `--model` or `HWO_MODEL` exits 2 before any gate work.
pub fn run(args: Args) -> Outcome {
    let ctx = match Ctx::new(&args) {
        Ok(ctx) => ctx,
        Err(outcome) => return outcome,
    };
    match args.gate {
        Gate::Tier(args) => tier::run(&ctx, &args),
        Gate::Premise => premise::run(&ctx),
        Gate::Plan(args) => plan::run(&ctx, &args),
        Gate::Visual => visual::run(&ctx),
        Gate::Citation(args) => citation::run(&ctx, &args),
    }
    .unwrap_or_else(|outcome| outcome)
}

/// What every gate works with: the session, its repo (for the log) and the Clef client.
struct Ctx {
    repo: Repo,
    session: Session,
    clef: Clef,
}

/// A judged answer: the parsed value, the raw answers and the fallback reason.
type Judged<T> = (Option<T>, Value, Option<String>);

impl Ctx {
    fn new(args: &Args) -> Result<Ctx, Outcome> {
        let model = clef::resolve_model(args.model.as_deref(), std::env::var("HWO_MODEL").ok())?;
        let (repo, session) = session::resolve(args.session)?;
        Ok(Ctx {
            repo,
            session,
            clef: Clef::new(model),
        })
    }

    /// `--issue` values, else every snapshot of the session.
    fn issues(&self, given: &[u64]) -> Vec<u64> {
        if given.is_empty() {
            self.session.issues()
        } else {
            given.to_vec()
        }
    }

    /// Label and text of each snapshot (`N`, `#N title` and body), then of the
    /// session's task (`task`) when present; a missing or invalid snapshot exits 2.
    fn issue_texts(&self, issues: &[u64]) -> Result<Vec<(String, String)>, Outcome> {
        let mut texts = issues
            .iter()
            .map(|n| {
                let path = self.session.dir.join(format!("issue-{n}.json"));
                let fail = |error: &str| Outcome::Fail {
                    code: Code::Invalid,
                    error: error.to_string(),
                    hint: format!(
                        "{}: gh issue view {n} --json number,title,body,url > {}",
                        path.display(),
                        path.display()
                    ),
                };
                let text = fs::read_to_string(&path).map_err(|_| fail("missing"))?;
                let snap: Value = serde_json::from_str(&text).map_err(|_| fail("invalid"))?;
                let field = |key: &str| snap[key].as_str().unwrap_or("").to_string();
                Ok((
                    n.to_string(),
                    format!("#{n} {}\n\n{}", field("title"), field("body")),
                ))
            })
            .collect::<Result<Vec<_>, Outcome>>()?;
        if let Some(task) = self.session.task() {
            texts.push(("task".to_string(), format!("task\n\n{task}")));
        }
        Ok(texts)
    }

    /// The snapshots' and task's texts joined, as one issue text.
    fn issue_text(&self, issues: &[u64]) -> Result<String, Outcome> {
        let texts: Vec<String> = self
            .issue_texts(issues)?
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        Ok(texts.join("\n\n---\n\n"))
    }

    /// The `stage` handoff validated as `hwo handoff check`; `None` when absent.
    fn handoff(&self, stage: Stage) -> Result<Option<Value>, Outcome> {
        let path = self.session.dir.join(stage.file());
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(Outcome::Fail {
                    code: Code::Unavailable,
                    error: format!("cannot read {}: {e}", path.display()),
                    hint: "check permissions on the session dir".to_string(),
                });
            }
        };
        let invalid = |reason: String| Outcome::Fail {
            code: Code::Invalid,
            error: "invalid".to_string(),
            hint: format!(
                "{}: {reason}; fix it and rerun `hwo handoff check {} --session {}`",
                path.display(),
                stage.name(),
                self.session.id
            ),
        };
        let value: Value =
            serde_json::from_str(&text).map_err(|e| invalid(format!("file is not JSON: {e}")))?;
        handoff::validate(stage, &value).map_err(invalid)?;
        Ok(Some(value))
    }

    /// The validated `stage` handoff; absent exits 2 `missing` with a re-spawn hint.
    fn require(&self, stage: Stage) -> Result<Value, Outcome> {
        self.handoff(stage)?.ok_or_else(|| Outcome::Fail {
            code: Code::Invalid,
            error: "missing".to_string(),
            hint: format!(
                "{} not found; re-spawn {} to write it",
                self.session.dir.join(stage.file()).display(),
                stage.author()
            ),
        })
    }

    /// One Clef request; `Err` is the fallback reason, never fatal.
    fn ask(&self, body: &Value) -> Result<Value, String> {
        self.clef.call(body, None).map(|r| r["answers"].clone())
    }

    /// [`Ctx::ask`], then `parse`; an answer `parse` rejects lacks `what` and falls back.
    fn judged<T>(
        &self,
        body: &Value,
        parse: impl FnOnce(&Value) -> Option<T>,
        what: &str,
    ) -> Judged<T> {
        let parsed = self.ask(body).and_then(|answers| {
            parse(&answers)
                .map(|t| (t, answers))
                .ok_or_else(|| format!("answer lacks {what}"))
        });
        match parsed {
            Ok((t, answers)) => (Some(t), answers, None),
            Err(error) => (None, Value::Null, Some(error)),
        }
    }
}

/// `issue` log value: one number, several joined by commas, none null.
fn issue_field(issues: &[u64]) -> Value {
    match issues {
        [] => Value::Null,
        [one] => json!(one),
        many => json!(
            many.iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

/// A gate's outcome, printed as `{gate, decision, proposal, answers, fallback, disagreement}`.
struct Report {
    gate: &'static str,
    /// A stop, rework, defect or FAIL: exit 1.
    stop: bool,
    decision: &'static str,
    proposal: Value,
    /// Answers of a real call; `Null` when skipped or on fallback.
    answers: Value,
    /// Fallback reason; `Some` sets `fallback: true`.
    error: Option<String>,
    disagreement: bool,
    /// Gate-specific output fields, merged into the report.
    extra: Value,
}

impl Report {
    /// The exit code and the printed report.
    fn output(self) -> (Code, Value) {
        let mut out = json!({
            "gate": self.gate,
            "decision": self.decision,
            "proposal": self.proposal,
            "answers": self.answers,
            "fallback": self.error.is_some(),
            "disagreement": self.disagreement,
        });
        if let (Some(out), Value::Object(extra)) = (out.as_object_mut(), self.extra) {
            out.extend(extra);
        }
        if let Some(error) = self.error {
            out["error"] = json!(error);
        }
        (if self.stop { Code::Decision } else { Code::Ok }, out)
    }

    /// Appends `row` (with `stage` and `fallback`) to the log, then prints the report.
    fn emit(self, ctx: &Ctx, mut row: Value) -> Result<Outcome, Outcome> {
        row["stage"] = json!(self.gate);
        row["fallback"] = json!(self.error.is_some());
        let logged = log::append(row, Some(&ctx.repo));
        let (code, mut out) = self.output();
        if let Err(e) = logged {
            out["log_error"] = json!(e.to_string());
        }
        Ok(Outcome::Report(code, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_field_matches_the_coder_log() {
        // Arrange / Act / Assert
        assert_eq!(issue_field(&[7]), json!(7));
        assert_eq!(issue_field(&[7, 9]), json!("7,9"));
        assert_eq!(issue_field(&[]), Value::Null);
    }
}

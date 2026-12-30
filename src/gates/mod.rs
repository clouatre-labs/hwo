// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate`: pure `questions` and `decide` per gate, `propose` in premise and plan (SPEC §5);
//! the shared call, fallback, log and output live here.

mod plan;
mod premise;
mod tier;
mod visual;

use std::fs;

use clap::Subcommand;
use serde_json::{Value, json};

use crate::clef::{self, CallError, Clef};
use crate::handoff::{self, Stage};
use crate::session::{self, Repo, Session};
use crate::{Code, Outcome, log};

#[derive(clap::Args)]
pub struct Args {
    /// Clef model, any clef* name; default: HWO_MODEL, else clef-2
    #[arg(long, global = true)]
    model: Option<String>,
    /// Session id; inferred when the cwd is inside .worktrees/<id>
    #[arg(long, global = true)]
    session: Option<u64>,
    #[command(subcommand)]
    gate: Gate,
}

#[derive(Subcommand)]
enum Gate {
    /// Validate a proposed tier (simple or full) with at most one Clef noul call
    #[command(after_help = "Example: hwo gate tier --proposed full --files 3 --lines 40 --issue 7")]
    Tier(tier::Args),
    /// Validate the scout premise verdict (plus guard's issue_risk) before PLAN
    #[command(after_help = "Example: hwo gate premise --session 1766100000")]
    Premise,
    /// Check the plan's external facts against the issue snapshots, with at most one Clef call
    #[command(after_help = "Example: hwo gate plan --issue 10")]
    Plan(plan::Args),
    /// Check each plan.visual[] screenshot for layout defects, one Clef call per image
    #[command(after_help = "Example: hwo gate visual --session 1766100000")]
    Visual,
}

/// Runs one `hwo gate`; a `--model` or `HWO_MODEL` that is not a Clef name exits 2 before any gate work.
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
    }
    .unwrap_or_else(|outcome| outcome)
}

/// What every gate works with: the session, its repo (for the log) and the Clef client.
struct Ctx {
    repo: Repo,
    session: Session,
    clef: Clef,
}

/// A judged answer: the parsed value, the raw answers, the usage `input_tokens`
/// and the fallback reason.
type Judged<T> = (Option<T>, Value, Option<u64>, Option<String>);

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
                let fail = |error: &str| {
                    let hint = format!(
                        "{}: gh issue view {n} --json number,title,body,url > {}",
                        path.display(),
                        path.display()
                    );
                    Outcome::fail(Code::Invalid, error, hint)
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
        let texts = self.issue_texts(issues)?;
        let texts: Vec<String> = texts.into_iter().map(|(_, t)| t).collect();
        Ok(texts.join("\n\n---\n\n"))
    }

    /// The `stage` handoff validated as `hwo handoff validate`; `None` when absent.
    fn handoff(&self, stage: Stage) -> Result<Option<Value>, Outcome> {
        handoff::read(stage, &self.session.dir, self.session.id)
    }

    /// The validated `stage` handoff; absent exits 2 `missing` with a re-spawn hint.
    fn require(&self, stage: Stage) -> Result<Value, Outcome> {
        let path = self.session.dir.join(stage.file());
        self.handoff(stage)?
            .ok_or_else(|| handoff::missing(&path, stage))
    }

    /// One Clef request, then [`parsed`]: any failure is a fallback, never fatal.
    fn judged<T>(
        &self,
        body: &Value,
        parse: impl FnOnce(&Value) -> Option<T>,
        what: &str,
    ) -> Judged<T> {
        parsed(self.clef.call(body, None), parse, what)
    }
}

/// `parse` over the answers of a call; an answer `parse` rejects lacks `what`
/// and falls back, as a failed call does.
fn parsed<T>(
    result: Result<Value, CallError>,
    parse: impl FnOnce(&Value) -> Option<T>,
    what: &str,
) -> Judged<T> {
    let parsed = result.map_err(|e| e.text).and_then(|result| {
        let answers = &result["answers"];
        let input_tokens = input_tokens_of(&result);
        parse(answers)
            .map(|t| (t, answers.clone(), input_tokens))
            .ok_or_else(|| format!("answer lacks {what}"))
    });
    match parsed {
        Ok((t, answers, input_tokens)) => (Some(t), answers, input_tokens, None),
        Err(error) => (None, Value::Null, None, Some(error)),
    }
}

/// `usage.input_tokens` of an unwrapped Clef result; `None` when absent, null or
/// not an integer.
fn input_tokens_of(result: &Value) -> Option<u64> {
    result["usage"]["input_tokens"].as_u64()
}

/// `issue` log value: one number, several joined by commas, none null.
fn issue_field(issues: &[u64]) -> Value {
    match issues {
        [] => Value::Null,
        [one] => json!(one),
        many => {
            let many: Vec<String> = many.iter().map(u64::to_string).collect();
            json!(many.join(","))
        }
    }
}

/// A gate's outcome, printed as `{gate, decision, proposal, answers, fallback}` plus
/// `disagreement` where the gate surfaces one (premise omits the key).
struct Report {
    gate: &'static str,
    /// Exit 1.
    stop: bool,
    decision: &'static str,
    proposal: Value,
    /// Answers of a real call; `Null` when skipped or on fallback.
    answers: Value,
    /// Fallback reason; `Some` sets `fallback: true`.
    error: Option<String>,
    disagreement: Option<bool>,
    /// `usage.input_tokens` of a real call; `None` when skipped, on fallback or
    /// when the provider returned no usage.
    input_tokens: Option<u64>,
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
        });
        if let Some(disagreement) = self.disagreement {
            out["disagreement"] = json!(disagreement);
        }
        if let (Some(out), Value::Object(extra)) = (out.as_object_mut(), self.extra) {
            out.extend(extra);
        }
        if let Some(error) = self.error {
            out["error"] = json!(error);
        }
        (if self.stop { Code::Decision } else { Code::Ok }, out)
    }

    /// The log row for this report: `stage`, `model`, `fallback`, any fallback
    /// `error` (unless the row has its own), and `input_tokens` as an integer only
    /// when the call carried usage.
    fn log_row(&self, model: &str, mut row: Value) -> Value {
        row["stage"] = json!(self.gate);
        row["model"] = json!(model);
        row["fallback"] = json!(self.error.is_some());
        if let Some(error) = &self.error
            && row["error"].is_null()
        {
            row["error"] = json!(error);
        }
        if let Some(input_tokens) = self.input_tokens {
            row["input_tokens"] = json!(input_tokens);
        }
        row
    }

    /// Appends `row` (with `session`, `stage`, `model`, `fallback` and any fallback
    /// `error`, unless the row has its own) to the log, then prints the report.
    fn emit(self, ctx: &Ctx, mut row: Value) -> Result<Outcome, Outcome> {
        row["session"] = json!(ctx.session.id.to_string());
        let logged = log::append(self.log_row(&ctx.clef.model, row), Some(&ctx.repo));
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

    fn report(input_tokens: Option<u64>, error: Option<&str>) -> Report {
        Report {
            gate: "tier",
            stop: false,
            decision: "confirm",
            proposal: json!("full"),
            answers: Value::Null,
            error: error.map(str::to_string),
            disagreement: Some(false),
            input_tokens,
            extra: json!({}),
        }
    }

    #[test]
    fn log_row_stamps_input_tokens_when_the_call_carried_usage() {
        // Arrange / Act: a successful call with usage 147
        let row = report(Some(147), None).log_row("clef-2", json!({"noul": 0.9}));

        // Assert: an integer is stamped, the row shape is otherwise unchanged
        assert_eq!(row["input_tokens"], json!(147));
        assert!(row["input_tokens"].is_u64());
        assert_eq!(row["stage"], json!("tier"));
        assert_eq!(row["model"], json!("clef-2"));
        assert_eq!(row["fallback"], json!(false));
        assert_eq!(row.as_object().unwrap().len(), 5);
    }

    #[test]
    fn log_row_omits_input_tokens_on_fallback() {
        // Arrange / Act: a fallback row (error present, usage None)
        let row = report(None, Some("no token")).log_row("clef-2", json!({}));

        // Assert: the key is absent, never null
        assert!(row.get("input_tokens").is_none());
        assert_eq!(row["fallback"], json!(true));
        assert_eq!(row["error"], json!("no token"));
    }

    #[test]
    fn input_tokens_of_rejects_null_and_non_numeric() {
        // Arrange / Act / Assert: null usage and a non-numeric value extract as None
        assert_eq!(
            input_tokens_of(&json!({"usage": {"input_tokens": 147}})),
            Some(147)
        );
        assert_eq!(input_tokens_of(&json!({"usage": Value::Null})), None);
        assert_eq!(
            input_tokens_of(&json!({"usage": {"input_tokens": "147"}})),
            None
        );
        assert_eq!(input_tokens_of(&json!({})), None);
    }
}

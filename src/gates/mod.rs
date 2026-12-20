// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate`: pure `propose`, `questions`, `decide` per gate (SPEC §5);
//! the shared call, fallback, log and output live here.

mod citation;
mod plan;
mod premise;
mod tier;
mod visual;

use std::sync::OnceLock;
use std::time::Duration;

use clap::Subcommand;
use serde_json::{Value, json};

use crate::{Code, Outcome, clef, log};

#[derive(clap::Args)]
pub struct Args {
    /// Clef model (clef, clef-2, clef-flash); default: HWO_MODEL, else clef-2
    #[arg(long, global = true)]
    model: Option<String>,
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
    Premise(premise::Args),
    /// Check the plan's external facts against the issue snapshots, with one Clef call
    #[command(after_help = "Example: hwo gate plan --issue 10")]
    Plan(plan::Args),
    /// Check each plan.visual[] screenshot for layout defects, one Clef call per image
    #[command(
        after_help = "Example: hwo gate visual  (reads 02-plan.json visual[] and shot-<name>.png)"
    )]
    Visual(visual::Args),
    /// Confirm or soften CHECK's mechanical citation verdict with one Clef call
    #[command(after_help = "Example: hwo gate citation --claims claims.json")]
    Citation(citation::Args),
}

/// Model resolved once by [`run`] before any gate calls [`ask`].
static MODEL: OnceLock<&'static str> = OnceLock::new();

/// Runs one `hwo gate`; an unknown `--model` or `HWO_MODEL` exits 2 before any gate work.
pub fn run(args: Args) -> Outcome {
    match clef::resolve_model(args.model.as_deref(), std::env::var("HWO_MODEL").ok()) {
        Ok(model) => MODEL.get_or_init(|| model),
        Err(outcome) => return outcome,
    };
    match args.gate {
        Gate::Tier(args) => tier::run(&args),
        Gate::Premise(args) => premise::run(&args),
        Gate::Plan(args) => plan::run(&args),
        Gate::Visual(args) => visual::run(&args),
        Gate::Citation(args) => citation::run(&args),
    }
}

/// One Clef request for a gate; `Err` is the fallback reason, never fatal.
fn ask(body: &Value) -> Result<Value, String> {
    let model = *MODEL.get().ok_or("gate model not resolved")?;
    let creds = clef::credentials()
        .ok_or("CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID must both be set")?;
    let mut body = body.clone();
    body["model"] = json!(model);
    let secs = if body.get("images").is_some() { 60 } else { 30 };
    clef::call(&creds, model, &body, Duration::from_secs(secs)).map(|r| r["answers"].clone())
}

/// A gate's outcome, printed as `{gate, decision, proposal, answers, fallback, disagreement}`.
struct Report {
    gate: &'static str,
    code: Code,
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
    /// Appends `row` (with `stage` and `fallback`) to the log, then prints the report.
    fn emit(self, mut row: Value) -> Outcome {
        let fallback = self.error.is_some();
        row["stage"] = json!(self.gate);
        row["fallback"] = json!(fallback);
        let mut out = json!({
            "gate": self.gate,
            "decision": self.decision,
            "proposal": self.proposal,
            "answers": self.answers,
            "fallback": fallback,
            "disagreement": self.disagreement,
        });
        if let (Some(out), Value::Object(extra)) = (out.as_object_mut(), self.extra) {
            out.extend(extra);
        }
        if let Some(error) = self.error {
            out["error"] = json!(error);
        }
        if let Err(e) = log::append(row) {
            out["log_error"] = json!(format!("{e:#}"));
        }
        Outcome::Report(self.code, out)
    }
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate risk` (SPEC §5).
//!
//! Post-`SCOUT` gate deciding whether to run `coder-guard` via a single
//! 4-level Clef `score` (`score >= 1.5`, fail-safe to `run_guard` on fallback).

use serde_json::{Value, json};

use super::{Ctx, Report, issue_field};
use crate::Outcome;
use crate::handoff::Stage;

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 1;
/// Expected-score threshold (0-indexed across 4 levels: 0..=3).
const SCORE_THRESHOLD: f64 = 1.5;

const SCORE_CRITERIA: &[&str] = &[
    "0: trivial or local change with clear conventions and no contract/API risk",
    "1: standard multi-file change following existing patterns with low risk",
    "2: touches external APIs, CLI/parser contracts, non-trivial edge cases, or coupling",
    "3: architectural decision, new abstraction, security/auth/money/CI surface, or breaking change",
];

#[derive(clap::Args)]
pub struct Args {
    /// Issue whose snapshot issue-<N>.json is sent (repeatable); default: every snapshot
    #[arg(long = "issue")]
    issues: Vec<u64>,
}

/// Parse `guard_risk` score in `[0.0, 3.0]`.
pub fn parse_score(answers: &Value) -> Option<f64> {
    answers["guard_risk"]["score"]
        .as_f64()
        .filter(|s| (0.0..=3.0).contains(s))
}

/// Build the `{state, questions}` payload for `guard_risk`.
pub fn questions(scout: &Value, issue_ask: &str) -> Value {
    json!({
        "state": {
            "issue_ask": issue_ask,
            "recommendation": scout["recommendation"],
            "premise": scout["premise"],
            "relevant_files": scout["relevant_files"],
            "approaches": scout["approaches"],
        },
        "questions": {
            "guard_risk": {
                "type": "score",
                "instructions": "Rate the risk of skipping an adversarial GUARD review before planning based on SCOUT's findings in `state`.",
                "criteria": SCORE_CRITERIA,
            }
        }
    })
}

/// Decide whether `GUARD` runs from a Clef `score`.
pub fn decide(score: f64) -> (bool, &'static str) {
    if score >= SCORE_THRESHOLD {
        (true, "run_guard")
    } else {
        (false, "skip_guard")
    }
}

/// Runs `hwo gate risk`: one Clef `score` call, failing safe to `run_guard`.
pub fn run(ctx: &Ctx, args: &Args) -> Result<Outcome, Outcome> {
    let scout = ctx.require(Stage::Scout)?;
    let issues = ctx.issues(&args.issues);
    let issue_ask = ctx.issue_text(&issues)?;
    let (score, answers, error) = ctx.judged(
        &questions(&scout, &issue_ask),
        parse_score,
        "a valid `guard_risk` score in [0, 3]",
    );
    let (run_guard, decision) = match score {
        Some(s) => decide(s),
        None => (true, "run_guard"),
    };

    let row = json!({
        "issue": issue_field(&issues),
        "run_guard": run_guard,
        "score": score,
        "gate_decision": decision,
        "wording_version": WORDING_VERSION,
    });
    Report {
        gate: "risk",
        stop: false,
        decision,
        proposal: json!("scout"),
        answers,
        error,
        disagreement: false,
        extra: json!({
            "run_guard": run_guard,
            "score": score,
        }),
    }
    .emit(ctx, row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decide_and_parse_score_respect_bounds_and_threshold() {
        // Arrange / Act / Assert
        assert_eq!(decide(1.49), (false, "skip_guard"));
        assert_eq!(decide(1.5), (true, "run_guard"));
        assert_eq!(
            parse_score(&json!({"guard_risk": {"score": 1.75}})),
            Some(1.75)
        );
        assert_eq!(parse_score(&json!({"guard_risk": {"score": 3.5}})), None);
    }

    #[test]
    fn questions_include_scout_state_and_four_score_levels() {
        // Arrange
        let scout = json!({
            "recommendation": "Use helper",
            "premise": {"need": {"verdict": "sound"}, "now": {"verdict": "ready"}},
            "relevant_files": [],
            "approaches": [],
        });

        // Act
        let body = questions(&scout, "#7 fix");

        // Assert
        assert_eq!(body["state"]["issue_ask"], "#7 fix");
        assert_eq!(body["questions"]["guard_risk"]["type"], "score");
        assert_eq!(
            body["questions"]["guard_risk"]["criteria"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
    }
}

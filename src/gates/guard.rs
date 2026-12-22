// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate guard` (SPEC §5).
//!
//! Post-`SCOUT` gate deciding whether to run `coder-guard`: deterministic
//! scout-structural `risk_floor` first, otherwise a 4-level Clef `score`
//! (`score >= 1.5`, fail-safe to `run_guard` on fallback).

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

/// Deterministic scout-structural risk floor from `01a-research-scout.json`.
pub fn risk_floor(scout: &Value) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    let need = scout["premise"]["need"]["verdict"].as_str();
    let now = scout["premise"]["now"]["verdict"].as_str();
    if matches!(need, Some("diverges" | "falsified")) || matches!(now, Some("blocked")) {
        reasons.push("premise_not_sound");
    }

    let complex_approach = scout["approaches"].as_array().is_some_and(|list| {
        list.iter().any(|a| {
            a["complexity"].as_str() == Some("complex")
                || a["files_touched"].as_u64().is_some_and(|n| n >= 5)
        })
    });
    if complex_approach {
        reasons.push("complex_approach");
    }

    reasons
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

/// Runs `hwo gate guard`: structural `risk_floor` first, else one Clef `score` call
/// (failing safe to `run_guard`).
pub fn run(ctx: &Ctx, args: &Args) -> Result<Outcome, Outcome> {
    let scout = ctx.require(Stage::Scout)?;
    let issues = ctx.issues(&args.issues);
    let issue_ask = ctx.issue_text(&issues)?;
    let floor_reasons = risk_floor(&scout);

    let (run_guard, decision, score, answers, error) = if !floor_reasons.is_empty() {
        (true, "run_guard", None, Value::Null, None)
    } else {
        let (parsed, answers, error) = ctx.judged(
            &questions(&scout, &issue_ask),
            parse_score,
            "a valid `guard_risk` score in [0, 3]",
        );
        let (run_guard, decision) = match parsed {
            Some(s) => decide(s),
            None => (true, "run_guard"),
        };
        (run_guard, decision, parsed, answers, error)
    };

    let row = json!({
        "issue": issue_field(&issues),
        "run_guard": run_guard,
        "score": score,
        "floor_reasons": floor_reasons,
        "gate_decision": decision,
        "wording_version": WORDING_VERSION,
    });
    Report {
        gate: "guard",
        stop: false,
        decision,
        proposal: json!("scout"),
        answers,
        error,
        disagreement: false,
        extra: json!({
            "run_guard": run_guard,
            "score": score,
            "floor_reasons": floor_reasons,
        }),
    }
    .emit(ctx, row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_scout() -> Value {
        json!({
            "recommendation": "Use existing helper in src/util.rs",
            "relevant_files": [{"path": "src/util.rs", "line_range": "1-20", "role": "helper"}],
            "premise": {
                "need": {"verdict": "sound", "outcome": "o", "evidence": ["a.rs:1"], "consumer": "c"},
                "now": {"verdict": "ready", "preconditions": ["ok: verified"]}
            },
            "approaches": [{"name": "A", "description": "Update helper", "complexity": "medium", "files_touched": 2}]
        })
    }

    #[test]
    fn clean_scout_has_empty_risk_floor() {
        // Arrange / Act / Assert
        assert!(risk_floor(&base_scout()).is_empty());
    }

    #[test]
    fn risk_floor_triggers_on_premise_and_complex_approach() {
        // Arrange
        let mut s1 = base_scout();
        s1["premise"]["need"]["verdict"] = json!("diverges");
        let mut s2 = base_scout();
        s2["approaches"][0]["complexity"] = json!("complex");

        // Act / Assert
        assert_eq!(risk_floor(&s1), vec!["premise_not_sound"]);
        assert_eq!(risk_floor(&s2), vec!["complex_approach"]);
    }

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
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate guard` (SPEC §5).
//!
//! Post-`SCOUT` gate deciding whether to run `coder-guard`: deterministic
//! `risk_floor` checks first, otherwise a 4-level Clef `score` question
//! (`score >= 1.5 || upper_tail >= 0.35`, fail-safe to `run_guard` on fallback).

use serde_json::{Map, Value, json};

use super::{Ctx, Report, issue_field};
use crate::Outcome;
use crate::handoff::Stage;

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 1;
/// Expected-score threshold (0-indexed across 4 levels: 0..=3).
const SCORE_THRESHOLD: f64 = 1.5;
/// Upper-tail probability mass threshold (`P(level >= 2)`).
const UPPER_TAIL_THRESHOLD: f64 = 0.35;

const HIGH_RISK_TOKENS: &[&str] = &[
    "auth",
    "oauth",
    "jwt",
    "secret",
    "crypto",
    "password",
    "payment",
    "billing",
    "stripe",
    "money",
    "treasury",
    "security",
    "migration",
    "schema",
];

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

/// Parsed Clef `score` answer for `guard_risk`.
#[derive(Debug, PartialEq)]
pub struct ScoreAnswer {
    pub score: f64,
    pub upper_tail: Option<f64>,
    pub probabilities: Option<Map<String, Value>>,
}

impl ScoreAnswer {
    /// Parse `<key>` score in `[0.0, 3.0]` and optional upper-tail mass `P(2) + P(3)`.
    pub fn parse(answers: &Value, key: &str) -> Option<Self> {
        let entry = &answers[key];
        let score = entry["score"]
            .as_f64()
            .filter(|s| (0.0..=3.0).contains(s))?;
        let probabilities = entry["probabilities"].as_object().cloned();
        let upper_tail = probabilities.as_ref().and_then(|probs| {
            let p2 = probs.get("2").and_then(Value::as_f64);
            let p3 = probs.get("3").and_then(Value::as_f64);
            match (p2, p3) {
                (Some(a), Some(b)) => Some(a + b),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }
        });
        Some(Self {
            score,
            upper_tail,
            probabilities,
        })
    }
}

/// True when `text` contains `.github/workflows` or a word-boundary match in `HIGH_RISK_TOKENS`.
fn has_high_risk_token(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains(".github/workflows") {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| !tok.is_empty() && HIGH_RISK_TOKENS.contains(&tok))
}

/// Deterministic risk floor from `01a-research-scout.json`.
pub fn risk_floor(scout: &Value) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    let need = scout["premise"]["need"]["verdict"].as_str();
    let now = scout["premise"]["now"]["verdict"].as_str();
    if matches!(need, Some("diverges" | "falsified")) || matches!(now, Some("blocked")) {
        reasons.push("premise_not_sound");
    }

    let approaches = scout["approaches"].as_array();
    let complex_approach = approaches.is_some_and(|list| {
        list.iter().any(|a| {
            a["complexity"].as_str() == Some("complex")
                || a["files_touched"].as_u64().is_some_and(|n| n >= 5)
        })
    });
    if complex_approach {
        reasons.push("complex_approach");
    }

    let file_hit = scout["relevant_files"].as_array().is_some_and(|files| {
        files
            .iter()
            .filter_map(|f| f["path"].as_str())
            .any(has_high_risk_token)
    });
    let approach_hit = approaches.is_some_and(|list| {
        list.iter()
            .filter_map(|a| a["description"].as_str())
            .any(has_high_risk_token)
    });
    let rec_hit = scout["recommendation"]
        .as_str()
        .is_some_and(has_high_risk_token);
    if file_hit || approach_hit || rec_hit {
        reasons.push("high_risk_surface");
    }

    reasons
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

/// Decide whether `GUARD` runs from a `ScoreAnswer`.
pub fn decide(answer: &ScoreAnswer) -> (bool, &'static str) {
    if answer.score >= SCORE_THRESHOLD
        || answer.upper_tail.is_some_and(|t| t >= UPPER_TAIL_THRESHOLD)
    {
        (true, "run_guard")
    } else {
        (false, "skip_guard")
    }
}

/// Runs `hwo gate guard`: deterministic `risk_floor` first, else one Clef `score` call
/// (failing safe to `run_guard`).
pub fn run(ctx: &Ctx, args: &Args) -> Result<Outcome, Outcome> {
    let scout = ctx.require(Stage::Scout)?;
    let issues = ctx.issues(&args.issues);
    let issue_ask = ctx.issue_text(&issues)?;
    let floor_reasons = risk_floor(&scout);

    let (run_guard, decision, answer, answers, error) = if !floor_reasons.is_empty() {
        (true, "run_guard", None, Value::Null, None)
    } else {
        let (parsed, answers, error) = ctx.judged(
            &questions(&scout, &issue_ask),
            |a| ScoreAnswer::parse(a, "guard_risk"),
            "a valid `guard_risk` score in [0, 3]",
        );
        let (run_guard, decision) = match &parsed {
            Some(ans) => decide(ans),
            None => (true, "run_guard"),
        };
        (run_guard, decision, parsed, answers, error)
    };

    let score = answer.as_ref().map(|a| a.score);
    let upper_tail = answer.as_ref().and_then(|a| a.upper_tail);
    let row = json!({
        "issue": issue_field(&issues),
        "run_guard": run_guard,
        "score": score,
        "upper_tail": upper_tail,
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
            "upper_tail": upper_tail,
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
        // Arrange
        let scout = base_scout();

        // Act / Assert
        assert!(risk_floor(&scout).is_empty());
    }

    #[test]
    fn risk_floor_triggers_on_premise_complex_and_high_risk_surfaces() {
        // Arrange
        let mut s1 = base_scout();
        s1["premise"]["need"]["verdict"] = json!("diverges");
        let mut s2 = base_scout();
        s2["approaches"][0]["complexity"] = json!("complex");
        let mut s3 = base_scout();
        s3["relevant_files"][0]["path"] = json!(".github/workflows/ci.yml");

        // Act / Assert
        assert_eq!(risk_floor(&s1), vec!["premise_not_sound"]);
        assert_eq!(risk_floor(&s2), vec!["complex_approach"]);
        assert_eq!(risk_floor(&s3), vec!["high_risk_surface"]);
    }

    #[test]
    fn high_risk_token_matcher_avoids_author_false_positive() {
        // Arrange
        let mut scout = base_scout();
        scout["relevant_files"][0]["path"] = json!("src/author_profile.rs");
        scout["recommendation"] = json!("Update author metadata");

        // Act / Assert
        assert!(risk_floor(&scout).is_empty());
    }

    #[test]
    fn decide_triggers_on_score_or_upper_tail_thresholds() {
        // Arrange
        let low = ScoreAnswer {
            score: 1.49,
            upper_tail: Some(0.34),
            probabilities: None,
        };
        let score_hit = ScoreAnswer {
            score: 1.5,
            upper_tail: Some(0.1),
            probabilities: None,
        };
        let tail_hit = ScoreAnswer {
            score: 1.2,
            upper_tail: Some(0.35),
            probabilities: None,
        };

        // Act / Assert
        assert_eq!(decide(&low), (false, "skip_guard"));
        assert_eq!(decide(&score_hit), (true, "run_guard"));
        assert_eq!(decide(&tail_hit), (true, "run_guard"));
    }

    #[test]
    fn score_answer_parses_score_and_upper_tail() {
        // Arrange
        let answers = json!({
            "guard_risk": {
                "type": "score",
                "score": 1.35,
                "probabilities": {"0": 0.15, "1": 0.45, "2": 0.30, "3": 0.10}
            }
        });

        // Act
        let parsed = ScoreAnswer::parse(&answers, "guard_risk").unwrap();

        // Assert
        assert_eq!(parsed.score, 1.35);
        assert!((parsed.upper_tail.unwrap() - 0.40).abs() < 1e-9);
    }
}

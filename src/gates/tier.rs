// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate tier` (SPEC §5).
//!
//! Binary `simple` vs `full` routing via a Clef `noul` question, paired with a
//! mechanical ceiling (`files > 1 || lines >= 50`).

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{Ctx, Report, issue_field};
use crate::Outcome;

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 3;
/// Minimum `noul` probability required to stay on `simple`.
const SIMPLE_THRESHOLD: f64 = 0.75;
/// Single-file line limit for the simple tier.
const SIMPLE_MAX_LINES: u64 = 50;

const DEFINITIONS: &str = "Two tiers:
- **Simple**: trivial single-file change (<50 lines), config/docs/CI only, no cross-repo research or architectural risk, safe to implement inline
- **Full**: needs SCOUT research (multi-file, >=50 lines, code logic, cross-repo reference, or ambiguous scope)";
const SIMPLE_CRITERION: &str =
    "simple: trivial single-file <50 lines, config/docs/CI, no research needed";
const FULL_CRITERION: &str =
    "full: needs SCOUT research (multi-file, >=50 lines, code logic, cross-repo, or ambiguous)";

#[derive(clap::Args)]
pub struct Args {
    /// Tier proposed (`simple` or `full`)
    #[arg(long, value_enum)]
    proposed: Tier,
    /// Files changed (evidence)
    #[arg(long)]
    files: u64,
    /// Lines changed (evidence)
    #[arg(long)]
    lines: u64,
    /// Issue whose snapshot issue-<N>.json is sent (repeatable); default: every snapshot
    #[arg(long = "issue")]
    issues: Vec<u64>,
}

/// The binary tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Simple,
    Full,
}

fn ceiling_full(files: u64, lines: u64) -> bool {
    files > 1 || lines >= SIMPLE_MAX_LINES
}

/// Question key and text per labelled subject: `tier_<N>` or `tier_task`,
/// or one `tier` question with no text for a session without any.
fn subjects(texts: Vec<(String, String)>) -> Vec<(String, String)> {
    if texts.is_empty() {
        return vec![("tier".to_string(), String::new())];
    }
    texts
        .into_iter()
        .map(|(label, text)| (format!("tier_{label}"), text))
        .collect()
}

/// Build the `{state, questions}` payload: one `tier_<N>` `noul` per issue,
/// each issue's text under `state.issue_text.tier_<N>`.
pub fn questions(subjects: &[(String, String)], proposed: Tier, files: u64, lines: u64) -> Value {
    let texts: Map<String, Value> = subjects
        .iter()
        .map(|(k, t)| (k.clone(), json!(t)))
        .collect();
    let questions: Map<String, Value> = subjects
        .iter()
        .map(|(key, _)| {
            let question = json!({
                "type": "noul",
                "instructions": format!("{DEFINITIONS}\n\nIs the issue in `state.issue_text.{key}` Simple?"),
                "criteria": { "true": SIMPLE_CRITERION, "false": FULL_CRITERION },
            });
            (key.clone(), question)
        })
        .collect();
    json!({
        "state": {
            "issue_text": texts,
            "proposed_tier": proposed,
            "evidence": { "files_changed": files, "lines_changed": lines },
        },
        "questions": questions,
    })
}

/// Minimum `noul` across every subject, in `[0.0, 1.0]`; `None` when any is missing or out of range.
fn parse(answers: &Value, subjects: &[(String, String)]) -> Option<f64> {
    subjects
        .iter()
        .map(|(key, _)| {
            answers[key]["noul"]
                .as_f64()
                .filter(|n| (0.0..=1.0).contains(n))
        })
        .collect::<Option<Vec<f64>>>()
        .and_then(|vals| vals.into_iter().reduce(f64::min))
}

fn outcome_for(proposed: Tier, target: Tier) -> (Tier, &'static str) {
    let decision = match (proposed, target) {
        (Tier::Simple, Tier::Full) => "escalate",
        (Tier::Full, Tier::Simple) => "demote",
        _ => "confirm",
    };
    (target, decision)
}

/// Binary decision with mechanical ceiling (`files > 1 || lines >= 50`) and
/// strict `simple` threshold (`min_noul >= 0.75`).
pub fn decide(proposed: Tier, files: u64, lines: u64, min_noul: f64) -> (Tier, &'static str) {
    let target = if !ceiling_full(files, lines) && min_noul >= SIMPLE_THRESHOLD {
        Tier::Simple
    } else {
        Tier::Full
    };
    outcome_for(proposed, target)
}

/// Fallback: the proposal stands, escalated to `full` when the evidence exceeds
/// the simple tier's single-file <50 lines ceiling.
pub fn fallback(proposed: Tier, files: u64, lines: u64) -> (Tier, &'static str) {
    let target = if ceiling_full(files, lines) {
        Tier::Full
    } else {
        proposed
    };
    outcome_for(proposed, target)
}

/// Runs `hwo gate tier`: one Clef `noul` call, else mechanical fallback.
pub fn run(ctx: &Ctx, args: &Args) -> Result<Outcome, Outcome> {
    let issues = ctx.issues(&args.issues);
    let subjects = subjects(ctx.issue_texts(&issues)?);
    let (proposed, files, lines) = (args.proposed, args.files, args.lines);
    // The ceiling forces `full` whatever the noul answers: skip the call.
    let (tier, decision, min_noul, answers, input_tokens, error) = if ceiling_full(files, lines) {
        let (tier, decision) = outcome_for(proposed, Tier::Full);
        (tier, decision, None, Value::Null, None, None)
    } else {
        let (min_noul, answers, input_tokens, error) = ctx.judged(
            &questions(&subjects, proposed, files, lines),
            |answers| parse(answers, &subjects),
            "a valid `tier_<N>` noul in [0, 1] per issue",
        );
        let (tier, decision) = match min_noul {
            Some(noul) => decide(proposed, files, lines, noul),
            None => fallback(proposed, files, lines),
        };
        (tier, decision, min_noul, answers, input_tokens, error)
    };
    let row = json!({
        "issue": issue_field(&issues),
        "tier": tier,
        "proposed_tier": proposed,
        "files": files,
        "lines": lines,
        "noul": min_noul,
        "gate_decision": decision,
        "wording_version": WORDING_VERSION,
    });
    Report {
        gate: "tier",
        stop: false,
        decision,
        proposal: json!(proposed),
        answers,
        error,
        disagreement: Some(tier != proposed),
        input_tokens,
        extra: json!({ "tier": tier, "noul": min_noul }),
    }
    .emit(ctx, row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_and_mechanical_ceiling_route_simple_vs_full() {
        // Arrange / Act / Assert
        assert_eq!(decide(Tier::Simple, 1, 10, 0.75), (Tier::Simple, "confirm"));
        assert_eq!(decide(Tier::Full, 1, 49, 0.90), (Tier::Simple, "demote"));
        assert_eq!(decide(Tier::Simple, 1, 10, 0.749), (Tier::Full, "escalate"));
        assert_eq!(decide(Tier::Simple, 2, 10, 0.99), (Tier::Full, "escalate"));
        assert_eq!(decide(Tier::Simple, 1, 50, 0.99), (Tier::Full, "escalate"));
    }

    #[test]
    fn multi_issue_parse_uses_minimum_noul_and_rejects_bad_values() {
        // Arrange
        let subjects = subjects(vec![
            ("7".to_string(), "#7 a".to_string()),
            ("9".to_string(), "#9 b".to_string()),
        ]);
        let answers = json!({
            "tier_7": {"type": "noul", "noul": 0.92},
            "tier_9": {"type": "noul", "noul": 0.61},
        });

        // Act / Assert
        assert_eq!(parse(&answers, &subjects), Some(0.61));
        assert_eq!(parse(&json!({}), &subjects), None);
        assert_eq!(
            parse(
                &json!({"tier_7": {"noul": 1.2}, "tier_9": {"noul": 0.5}}),
                &subjects
            ),
            None
        );
    }

    #[test]
    fn fallback_keeps_proposal_within_ceiling_and_escalates_above() {
        // Arrange / Act / Assert
        assert_eq!(fallback(Tier::Simple, 1, 49), (Tier::Simple, "confirm"));
        assert_eq!(fallback(Tier::Simple, 1, 50), (Tier::Full, "escalate"));
        assert_eq!(fallback(Tier::Simple, 2, 10), (Tier::Full, "escalate"));
        assert_eq!(fallback(Tier::Full, 3, 40), (Tier::Full, "confirm"));
    }
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate tier` (SPEC §5).
//!
//! Binary `simple` vs `full` routing via a Clef `noul` question, paired with a
//! mechanical ceiling (`files > 1 || lines >= 50`).

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{Ctx, Report, issue_field};
use crate::{Outcome, log};

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 3;
/// Minimum `noul` probability required to stay on `simple`.
const SIMPLE_THRESHOLD: f64 = 0.75;
/// Real-call confirm rows needed to skip the judge.
const STREAK: usize = 20;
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
    /// Tier proposed (`simple` or `full`; `medium` and `complex` alias to `full`)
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

/// The binary tier ladder, lowest first (`medium` and `complex` alias to `full`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Simple,
    #[value(alias = "medium", alias = "complex")]
    Full,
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

/// Binary decision with mechanical ceiling (`files > 1 || lines >= 50`) and
/// strict `simple` threshold (`min_noul >= 0.75`).
pub fn decide(proposed: Tier, files: u64, lines: u64, min_noul: f64) -> (Tier, &'static str) {
    if files > 1 || lines >= SIMPLE_MAX_LINES {
        return (
            Tier::Full,
            if proposed == Tier::Simple {
                "escalate"
            } else {
                "confirm"
            },
        );
    }
    if min_noul >= SIMPLE_THRESHOLD {
        (
            Tier::Simple,
            if proposed == Tier::Full {
                "demote"
            } else {
                "confirm"
            },
        )
    } else {
        (
            Tier::Full,
            if proposed == Tier::Simple {
                "escalate"
            } else {
                "confirm"
            },
        )
    }
}

/// Fallback: the proposal stands, escalated to `full` when the evidence exceeds
/// the simple tier's single-file <50 lines ceiling.
pub fn fallback(proposed: Tier, files: u64, lines: u64) -> (Tier, &'static str) {
    if files > 1 || lines >= SIMPLE_MAX_LINES {
        (
            Tier::Full,
            if proposed == Tier::Simple {
                "escalate"
            } else {
                "confirm"
            },
        )
    } else {
        (proposed, "confirm")
    }
}

/// Skip the judge only for `full` when the last 20 real-call tier rows
/// (`judge_skipped != true`, `fallback != true`) are all `confirm`; never
/// streak-skip `simple` because false `simple` runs are costly.
pub fn streak(proposed: Tier, rows: &[Value]) -> bool {
    let real: Vec<&Value> = rows
        .iter()
        .filter(|r| r["stage"] == "tier" && r["judge_skipped"] != true && r["fallback"] != true)
        .collect();
    proposed == Tier::Full
        && real.len() >= STREAK
        && real[real.len() - STREAK..]
            .iter()
            .all(|r| r["gate_decision"] == "confirm")
}

/// Tier and decision: the judge's `min_noul`, else confirm on a streak skip,
/// else the mechanical fallback.
fn resolve(args: &Args, min_noul: Option<f64>, skipped: bool) -> (Tier, &'static str) {
    match (min_noul, skipped) {
        (Some(noul), _) => decide(args.proposed, args.files, args.lines, noul),
        (None, true) => (args.proposed, "confirm"),
        (None, false) => fallback(args.proposed, args.files, args.lines),
    }
}

/// Runs `hwo gate tier`: streak skip (for `full`), else one Clef call, else fallback.
pub fn run(ctx: &Ctx, args: &Args) -> Result<Outcome, Outcome> {
    let issues = ctx.issues(&args.issues);
    let subjects = subjects(ctx.issue_texts(&issues)?);
    let (proposed, files, lines) = (args.proposed, args.files, args.lines);
    let skipped = streak(proposed, &log::tail(log::TAIL));
    let (min_noul, answers, error) = if skipped {
        (None, Value::Null, None)
    } else {
        ctx.judged(
            &questions(&subjects, proposed, files, lines),
            |answers| parse(answers, &subjects),
            "a valid `tier_<N>` noul in [0, 1] per issue",
        )
    };
    let (tier, decision) = resolve(args, min_noul, skipped);
    let row = json!({
        "issue": issue_field(&issues),
        "tier": tier,
        "proposed_tier": proposed,
        "noul": min_noul,
        "gate_decision": decision,
        "judge_skipped": skipped,
        "wording_version": WORDING_VERSION,
    });
    let disagreement = tier != proposed;
    Report {
        gate: "tier",
        stop: false,
        decision,
        proposal: json!(proposed),
        answers,
        error,
        disagreement,
        extra: json!({ "tier": tier, "judge_skipped": skipped, "noul": min_noul }),
    }
    .emit(ctx, row)
}

#[cfg(test)]
mod tests {
    use clap::ValueEnum;

    use super::*;

    fn rows(decisions: &[&str]) -> Vec<Value> {
        decisions
            .iter()
            .map(|d| json!({"stage": "tier", "gate_decision": d, "fallback": false}))
            .collect()
    }

    #[test]
    fn high_noul_within_ceiling_selects_simple() {
        // Arrange / Act / Assert
        assert_eq!(decide(Tier::Simple, 1, 10, 0.75), (Tier::Simple, "confirm"));
        assert_eq!(decide(Tier::Full, 1, 49, 0.90), (Tier::Simple, "demote"));
    }

    #[test]
    fn below_threshold_selects_full() {
        // Arrange / Act / Assert
        assert_eq!(decide(Tier::Simple, 1, 10, 0.749), (Tier::Full, "escalate"));
        assert_eq!(decide(Tier::Full, 1, 10, 0.50), (Tier::Full, "confirm"));
    }

    #[test]
    fn mechanical_ceiling_overrides_high_noul() {
        // Arrange / Act / Assert
        assert_eq!(decide(Tier::Simple, 2, 10, 0.99), (Tier::Full, "escalate"));
        assert_eq!(decide(Tier::Simple, 1, 50, 0.99), (Tier::Full, "escalate"));
        assert_eq!(decide(Tier::Full, 2, 60, 0.99), (Tier::Full, "confirm"));
    }

    #[test]
    fn cli_aliases_map_medium_and_complex_to_full() {
        // Arrange / Act / Assert
        assert_eq!(Tier::from_str("medium", false).unwrap(), Tier::Full);
        assert_eq!(Tier::from_str("complex", false).unwrap(), Tier::Full);
        assert_eq!(Tier::from_str("full", false).unwrap(), Tier::Full);
        assert_eq!(Tier::from_str("simple", false).unwrap(), Tier::Simple);
    }

    #[test]
    fn multi_issue_parse_uses_minimum_noul() {
        // Arrange
        let subjects = subjects(vec![
            ("7".to_string(), "#7 a".to_string()),
            ("9".to_string(), "#9 b".to_string()),
        ]);
        let answers = json!({
            "tier_7": {"type": "noul", "noul": 0.92},
            "tier_9": {"type": "noul", "noul": 0.61},
        });

        // Act
        let min = parse(&answers, &subjects);

        // Assert
        assert_eq!(min, Some(0.61));
    }

    #[test]
    fn parse_rejects_missing_or_out_of_range_noul() {
        // Arrange
        let subjects = subjects(vec![("7".to_string(), "#7 a".to_string())]);
        let missing = json!({});
        let out_of_range = json!({"tier_7": {"type": "noul", "noul": 1.2}});

        // Act / Assert
        assert_eq!(parse(&missing, &subjects), None);
        assert_eq!(parse(&out_of_range, &subjects), None);
    }

    #[test]
    fn questions_send_binary_noul_per_issue() {
        // Arrange
        let subjects = subjects(vec![
            ("7".to_string(), "#7 a".to_string()),
            ("task".to_string(), "task\n\nfix".to_string()),
        ]);

        // Act
        let body = questions(&subjects, Tier::Simple, 1, 10);

        // Assert
        assert_eq!(body["state"]["proposed_tier"], "simple");
        assert_eq!(body["state"]["evidence"]["lines_changed"], 10);
        assert_eq!(body["questions"]["tier_7"]["type"], "noul");
        assert_eq!(body["questions"]["tier_task"]["type"], "noul");
        assert_eq!(
            body["questions"]["tier_7"]["criteria"]
                .as_object()
                .unwrap()
                .len(),
            2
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

    #[test]
    fn twenty_confirms_skip_full_only_never_simple() {
        // Arrange
        let log = rows(&["confirm"; 20]);

        // Act / Assert
        assert!(streak(Tier::Full, &log));
        assert!(!streak(Tier::Simple, &log));
    }

    #[test]
    fn nineteen_confirms_do_not_skip() {
        // Arrange
        let log = rows(&["confirm"; 19]);

        // Act / Assert
        assert!(!streak(Tier::Full, &log));
    }
}

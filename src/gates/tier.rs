// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate tier` (SPEC §5).
//!
//! Wording, mapping, thresholds, streak skip and fallback are ported from the
//! coder skill: `SKILL.md` Constraints #2 and #9 and
//! `premise-gate.schema.json` `x-gate-rules.tier_escalation`.

use std::fs;
use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{Report, ask};
use crate::{Code, Outcome, log, session};

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 1;
/// `x-gate-rules.tier_escalation.hold_threshold`.
const HOLD_THRESHOLD: f64 = 0.3;
/// Real-call confirm rows needed to skip the judge.
const STREAK: usize = 20;
/// Constraint #2 single-file line limit for the simple tier.
const SIMPLE_MAX_LINES: u64 = 50;

/// Constraint #2 tier definitions, verbatim.
const DEFINITIONS: &str = "Three tiers:
- **Simple** (config, docs, CI, single-file <50 lines, no cross-repo research)
- **Medium** (multi-file docs, cross-repo reference, well-understood patterns, no new abstractions, code >50 lines single- or multi-file)
- **Complex** (architectural decisions, new abstractions, security-sensitive)";
const CONFIRM: &str = "proposed tier matches the definitions";
const PROMOTE: &str = "change warrants one tier higher";
const DEMOTE: &str = "one tier lower suffices";

#[derive(clap::Args)]
pub struct Args {
    /// Tier proposed from Constraint #2 (simple, medium, complex)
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
    /// Session id; inferred when the cwd is inside .worktrees/<id>
    #[arg(long)]
    session: Option<u64>,
}

/// The tier ladder, lowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Simple,
    Medium,
    Complex,
}

impl Tier {
    fn up(self) -> Tier {
        match self {
            Tier::Simple => Tier::Medium,
            _ => Tier::Complex,
        }
    }

    fn down(self) -> Tier {
        match self {
            Tier::Complex => Tier::Medium,
            _ => Tier::Simple,
        }
    }
}

/// The judge's `tier` answer.
#[derive(Debug, PartialEq)]
pub struct Answer {
    choice: String,
    confidence: Option<f64>,
    probabilities: Option<Map<String, Value>>,
}

impl Answer {
    /// The `tier` choice answer; `None` when absent or off the criteria.
    fn parse(answers: &Value) -> Option<Answer> {
        let tier = &answers["tier"];
        let choice = tier["choice"].as_str()?;
        ["confirm", "promote", "demote"]
            .contains(&choice)
            .then(|| Answer {
                choice: choice.to_string(),
                confidence: tier["confidence"].as_f64(),
                probabilities: tier["probabilities"].as_object().cloned(),
            })
    }

    /// Top option probability minus runner-up, for calibration only.
    fn margin(&self) -> Option<f64> {
        let mut p: Vec<f64> = self
            .probabilities
            .as_ref()?
            .values()
            .filter_map(Value::as_f64)
            .collect();
        p.sort_by(|a, b| b.total_cmp(a));
        let margin = p.first()? - p.get(1)?;
        Some((margin * 1e4).round() / 1e4)
    }
}

/// The Constraint #9 request: `{state, questions}`.
pub fn questions(issue_text: &str, proposed: Tier, files: u64, lines: u64) -> Value {
    json!({
        "state": {
            "issue_text": issue_text,
            "proposed_tier": proposed,
            "evidence": { "files_changed": files, "lines_changed": lines },
        },
        "questions": {
            "tier": {
                "type": "choice",
                "instructions": DEFINITIONS,
                "criteria": { "confirm": CONFIRM, "promote": PROMOTE, "demote": DEMOTE },
            }
        }
    })
}

/// Direct mapping clamped to the ladder; below the hold threshold uncertainty
/// moves up only: `demote` holds, `confirm` escalates, `promote` maps directly.
/// No confidence: direct mapping.
pub fn decide(proposed: Tier, answer: &Answer) -> (Tier, &'static str) {
    let unsure = answer.confidence.is_some_and(|c| c < HOLD_THRESHOLD);
    match (answer.choice.as_str(), unsure) {
        ("promote", _) => (proposed.up(), "promote"),
        ("demote", false) => (proposed.down(), "demote"),
        ("demote", true) => (proposed, "hold"),
        (_, true) => (proposed.up(), "escalate"),
        _ => (proposed, "confirm"),
    }
}

/// Fallback: the proposal stands, with Constraint #2's "choose the higher one"
/// tie-break when the evidence exceeds the simple tier's single-file <50 lines.
pub fn fallback(proposed: Tier, files: u64, lines: u64) -> (Tier, &'static str) {
    let floor = if files > 1 || lines >= SIMPLE_MAX_LINES {
        Tier::Medium
    } else {
        Tier::Simple
    };
    if floor > proposed {
        (floor, "escalate")
    } else {
        (proposed, "confirm")
    }
}

/// The last 20 real-call tier rows (`judge_skipped != true`, `fallback != true`)
/// are all `confirm`; fewer than 20 rows fail safe toward calling the judge.
pub fn streak(rows: &[Value]) -> bool {
    let real: Vec<&Value> = rows
        .iter()
        .filter(|r| r["stage"] == "tier" && r["judge_skipped"] != true && r["fallback"] != true)
        .collect();
    real.len() >= STREAK
        && real[real.len() - STREAK..]
            .iter()
            .all(|r| r["gate_decision"] == "confirm")
}

/// Skip the judge on a confirm streak, never for `complex`.
pub fn skip(proposed: Tier, rows: &[Value]) -> bool {
    proposed != Tier::Complex && streak(rows)
}

/// `issue` log value: one number, several joined by commas, none null.
pub(super) fn issue_field(issues: &[u64]) -> Value {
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

/// `#N title` and body of each snapshot; a missing snapshot exits 2.
pub(super) fn issue_text(dir: &Path, issues: &[u64]) -> Result<String, Outcome> {
    issues
        .iter()
        .map(|n| {
            let path = dir.join(format!("issue-{n}.json"));
            let snap: Value = fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .ok_or_else(|| Outcome::Fail {
                    code: Code::Invalid,
                    error: format!("missing or invalid issue snapshot {}", path.display()),
                    hint: format!(
                        "gh issue view {n} --json number,title,body,url > {}",
                        path.display()
                    ),
                })?;
            let (title, body) = (snap["title"].as_str(), snap["body"].as_str());
            Ok(format!(
                "#{n} {}\n\n{}",
                title.unwrap_or(""),
                body.unwrap_or("")
            ))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|texts| texts.join("\n\n---\n\n"))
}

/// Runs `hwo gate tier`: streak skip, else one Clef call, else fallback.
pub fn run(args: &Args) -> Outcome {
    let (_, session) = match session::resolve(args.session) {
        Ok(found) => found,
        Err(outcome) => return outcome,
    };
    let issues = if args.issues.is_empty() {
        session.issues()
    } else {
        args.issues.clone()
    };
    let text = match issue_text(&session.dir, &issues) {
        Ok(text) => text,
        Err(outcome) => return outcome,
    };
    let (proposed, files, lines) = (args.proposed, args.files, args.lines);
    let skipped = skip(proposed, &log::tail(log::TAIL));
    let (answer, answers, error) = if skipped {
        (None, Value::Null, None)
    } else {
        match ask(&questions(&text, proposed, files, lines)).and_then(|answers| {
            Answer::parse(&answers)
                .map(|a| (a, answers))
                .ok_or_else(|| "answer has no valid `tier` choice".to_string())
        }) {
            Ok((answer, answers)) => (Some(answer), answers, None),
            Err(error) => (None, Value::Null, Some(error)),
        }
    };
    let (tier, decision) = match (&answer, skipped) {
        (Some(answer), _) => decide(proposed, answer),
        (None, true) => (proposed, "confirm"),
        (None, false) => fallback(proposed, files, lines),
    };
    let row = json!({
        "issue": issue_field(&issues),
        "tier": tier,
        "proposed_tier": proposed,
        "confidence": answer.as_ref().and_then(|a| a.confidence),
        "margin": answer.as_ref().and_then(Answer::margin),
        "probabilities": answer.as_ref().and_then(|a| a.probabilities.clone()),
        "gate_decision": decision,
        "judge_skipped": skipped,
        "wording_version": WORDING_VERSION,
    });
    Report {
        gate: "tier",
        code: Code::Ok,
        decision,
        proposal: json!(proposed),
        answers,
        error,
        disagreement: answer.as_ref().is_some_and(|a| a.choice != "confirm"),
        extra: json!({ "tier": tier, "judge_skipped": skipped }),
    }
    .emit(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(choice: &str, confidence: Option<f64>) -> Answer {
        Answer {
            choice: choice.to_string(),
            confidence,
            probabilities: None,
        }
    }

    fn rows(decisions: &[&str]) -> Vec<Value> {
        decisions
            .iter()
            .map(|d| json!({"stage": "tier", "gate_decision": d, "fallback": false}))
            .collect()
    }

    #[test]
    fn high_confidence_maps_directly() {
        // Arrange
        let cases = [
            ("confirm", Tier::Medium, (Tier::Medium, "confirm")),
            ("promote", Tier::Medium, (Tier::Complex, "promote")),
            ("demote", Tier::Medium, (Tier::Simple, "demote")),
        ];

        // Act / Assert
        for (choice, proposed, expected) in cases {
            assert_eq!(
                decide(proposed, &answer(choice, Some(0.9))),
                expected,
                "{choice}"
            );
        }
    }

    #[test]
    fn low_confidence_moves_up_only() {
        // Arrange
        let cases = [
            ("confirm", Tier::Simple, (Tier::Medium, "escalate")),
            ("promote", Tier::Simple, (Tier::Medium, "promote")),
            ("demote", Tier::Medium, (Tier::Medium, "hold")),
        ];

        // Act / Assert
        for (choice, proposed, expected) in cases {
            assert_eq!(
                decide(proposed, &answer(choice, Some(0.29))),
                expected,
                "{choice}"
            );
        }
    }

    #[test]
    fn moves_clamp_to_the_ladder() {
        // Arrange / Act / Assert
        assert_eq!(
            decide(Tier::Complex, &answer("promote", Some(0.9))),
            (Tier::Complex, "promote")
        );
        assert_eq!(
            decide(Tier::Simple, &answer("demote", Some(0.9))),
            (Tier::Simple, "demote")
        );
        assert_eq!(
            decide(Tier::Complex, &answer("confirm", Some(0.1))),
            (Tier::Complex, "escalate")
        );
    }

    #[test]
    fn missing_confidence_maps_directly() {
        // Arrange / Act / Assert
        assert_eq!(
            decide(Tier::Medium, &answer("demote", None)),
            (Tier::Simple, "demote")
        );
    }

    #[test]
    fn threshold_is_exclusive() {
        // Arrange / Act / Assert
        assert_eq!(
            decide(Tier::Medium, &answer("confirm", Some(0.3))),
            (Tier::Medium, "confirm")
        );
    }

    #[test]
    fn parse_reads_choice_and_rejects_unknown_ones() {
        // Arrange
        let good = json!({"tier": {"type": "choice", "choice": "promote", "confidence": 0.6,
            "probabilities": {"confirm": 0.2, "promote": 0.7, "demote": 0.1}}});
        let bad = json!({"tier": {"type": "choice", "choice": "maybe"}});

        // Act
        let parsed = Answer::parse(&good).unwrap();

        // Assert
        assert_eq!(parsed.choice, "promote");
        assert_eq!(parsed.margin(), Some(0.5));
        assert_eq!(Answer::parse(&bad), None);
    }

    #[test]
    fn questions_follow_the_skill_payload() {
        // Arrange / Act
        let body = questions("#7 gate", Tier::Simple, 1, 10);

        // Assert
        assert_eq!(body["state"]["proposed_tier"], "simple");
        assert_eq!(body["state"]["evidence"]["lines_changed"], 10);
        let tier = &body["questions"]["tier"];
        assert_eq!(tier["type"], "choice");
        assert!(
            tier["instructions"]
                .as_str()
                .unwrap()
                .contains("single-file <50 lines")
        );
        assert_eq!(tier["criteria"].as_object().unwrap().len(), 3);
    }

    #[test]
    fn fallback_keeps_the_proposal_within_the_evidence() {
        // Arrange / Act / Assert
        assert_eq!(fallback(Tier::Medium, 3, 40), (Tier::Medium, "confirm"));
        assert_eq!(fallback(Tier::Simple, 1, 49), (Tier::Simple, "confirm"));
    }

    #[test]
    fn fallback_breaks_ties_toward_the_higher_tier() {
        // Arrange / Act / Assert
        assert_eq!(fallback(Tier::Simple, 1, 50), (Tier::Medium, "escalate"));
        assert_eq!(fallback(Tier::Simple, 2, 10), (Tier::Medium, "escalate"));
    }

    #[test]
    fn twenty_confirms_skip_simple_and_medium_never_complex() {
        // Arrange
        let log = rows(&["confirm"; 20]);

        // Act / Assert
        assert!(skip(Tier::Simple, &log));
        assert!(skip(Tier::Medium, &log));
        assert!(!skip(Tier::Complex, &log));
    }

    #[test]
    fn nineteen_confirms_do_not_skip() {
        // Arrange
        let log = rows(&["confirm"; 19]);

        // Act / Assert
        assert!(!skip(Tier::Simple, &log));
    }

    #[test]
    fn streak_ignores_skipped_and_fallback_rows_and_breaks_on_change() {
        // Arrange
        let mut log = rows(&["confirm"; 19]);
        log.push(json!({"stage": "tier", "gate_decision": "confirm", "judge_skipped": true}));
        log.push(json!({"stage": "tier", "gate_decision": "confirm", "fallback": true}));
        log.push(json!({"stage": "premise", "gate_decision": "proceed"}));
        let mut broken = rows(&["confirm"; 20]);
        broken[19]["gate_decision"] = json!("promote");

        // Act / Assert
        assert!(!streak(&log));
        assert!(!streak(&broken));
    }

    #[test]
    fn issue_field_matches_the_coder_log() {
        // Arrange / Act / Assert
        assert_eq!(issue_field(&[7]), json!(7));
        assert_eq!(issue_field(&[7, 9]), json!("7,9"));
        assert_eq!(issue_field(&[]), Value::Null);
    }
}

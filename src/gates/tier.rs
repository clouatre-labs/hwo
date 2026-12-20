// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate tier` (SPEC §5).
//!
//! Wording, mapping, thresholds, streak skip and fallback are ported from the
//! coder skill: `SKILL.md` Constraints #2 and #9 and
//! `premise-gate.schema.json` `x-gate-rules.tier_escalation`.

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{Ctx, Report, issue_field};
use crate::{Outcome, log};

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 2;
/// `x-gate-rules.tier_escalation.hold_threshold`.
const HOLD_THRESHOLD: f64 = 0.3;
/// Real-call confirm rows needed to skip the judge.
const STREAK: usize = 20;
/// Constraint #2 single-file line limit for the simple tier.
const SIMPLE_MAX_LINES: u64 = 50;

/// The parentheticals of Constraint #2's tier definitions.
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

/// The judge's answer to one `tier_<N>` question.
#[derive(Debug, PartialEq)]
pub struct Answer {
    choice: String,
    confidence: Option<f64>,
    probabilities: Option<Map<String, Value>>,
}

impl Answer {
    /// One question's choice answer; `None` when absent or off the criteria.
    fn parse(tier: &Value) -> Option<Answer> {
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

/// The Constraint #9 request: one `tier_<N>` choice per issue, each issue's
/// text under `state.issue_text.tier_<N>`.
pub fn questions(subjects: &[(String, String)], proposed: Tier, files: u64, lines: u64) -> Value {
    let texts: Map<String, Value> = subjects
        .iter()
        .map(|(k, t)| (k.clone(), json!(t)))
        .collect();
    let questions: Map<String, Value> = subjects
        .iter()
        .map(|(key, _)| {
            let question = json!({
                "type": "choice",
                "instructions": format!("{DEFINITIONS}\n\nJudge the issue in `state.issue_text.{key}`."),
                "criteria": { "confirm": CONFIRM, "promote": PROMOTE, "demote": DEMOTE },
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

/// Every subject's answer, in order; `None` when any is missing or invalid.
fn parse(answers: &Value, subjects: &[(String, String)]) -> Option<Vec<Answer>> {
    subjects
        .iter()
        .map(|(key, _)| Answer::parse(&answers[key]))
        .collect()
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

/// Skip the judge, never for `complex` (`x-gate-rules.tier_escalation.judge_skip_streak`),
/// when the last 20 real-call tier rows (`judge_skipped != true`, `fallback != true`)
/// are all `confirm`; fewer than 20 rows fail safe toward calling the judge.
pub fn streak(proposed: Tier, rows: &[Value]) -> bool {
    let real: Vec<&Value> = rows
        .iter()
        .filter(|r| r["stage"] == "tier" && r["judge_skipped"] != true && r["fallback"] != true)
        .collect();
    proposed != Tier::Complex
        && real.len() >= STREAK
        && real[real.len() - STREAK..]
            .iter()
            .all(|r| r["gate_decision"] == "confirm")
}

/// Per-issue decisions; the session keeps the highest tier (the first on a tie).
pub fn highest(proposed: Tier, answers: &[Answer]) -> Option<(Tier, &'static str, &Answer)> {
    answers
        .iter()
        .map(|a| {
            let (tier, decision) = decide(proposed, a);
            (tier, decision, a)
        })
        .reduce(|best, next| if next.0 > best.0 { next } else { best })
}

/// Tier and decision: the judge's highest answer, else confirm on a streak skip, else the
/// mechanical fallback; plus that answer.
fn resolve<'a>(
    args: &Args,
    parsed: Option<&'a [Answer]>,
    skipped: bool,
) -> (Tier, &'static str, Option<&'a Answer>) {
    let best = parsed.and_then(|answers| highest(args.proposed, answers));
    let (tier, decision) = match (best, skipped) {
        (Some((tier, decision, _)), _) => (tier, decision),
        (None, true) => (args.proposed, "confirm"),
        (None, false) => fallback(args.proposed, args.files, args.lines),
    };
    (tier, decision, best.map(|(_, _, answer)| answer))
}

/// Runs `hwo gate tier`: streak skip, else one Clef call, else fallback.
pub fn run(ctx: &Ctx, args: &Args) -> Result<Outcome, Outcome> {
    let issues = ctx.issues(&args.issues);
    let subjects = subjects(ctx.issue_texts(&issues)?);
    let (proposed, files, lines) = (args.proposed, args.files, args.lines);
    let skipped = streak(proposed, &log::tail(log::TAIL));
    let (parsed, answers, error) = if skipped {
        (None, Value::Null, None)
    } else {
        ctx.judged(
            &questions(&subjects, proposed, files, lines),
            |answers| parse(answers, &subjects),
            "a valid `tier_<N>` choice per issue",
        )
    };
    let (tier, decision, answer) = resolve(args, parsed.as_deref(), skipped);
    let row = json!({
        "issue": issue_field(&issues),
        "tier": tier,
        "proposed_tier": proposed,
        "confidence": answer.and_then(|a| a.confidence),
        "margin": answer.and_then(Answer::margin),
        "probabilities": answer.and_then(|a| a.probabilities.clone()),
        "gate_decision": decision,
        "judge_skipped": skipped,
        "wording_version": WORDING_VERSION,
    });
    let disagreement = parsed.iter().flatten().any(|a| a.choice != "confirm");
    Report {
        gate: "tier",
        stop: false,
        decision,
        proposal: json!(proposed),
        answers,
        error,
        disagreement,
        extra: json!({ "tier": tier, "judge_skipped": skipped }),
    }
    .emit(ctx, row)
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
        let good = json!({"type": "choice", "choice": "promote", "confidence": 0.6,
            "probabilities": {"confirm": 0.2, "promote": 0.7, "demote": 0.1}});
        let bad = json!({"type": "choice", "choice": "maybe"});

        // Act
        let parsed = Answer::parse(&good).unwrap();

        // Assert
        assert_eq!(parsed.choice, "promote");
        assert_eq!(parsed.margin(), Some(0.5));
        assert_eq!(Answer::parse(&bad), None);
    }

    #[test]
    fn questions_ask_one_tier_question_per_issue() {
        // Arrange
        let subjects = subjects(labelled(&[("7", "#7 a"), ("9", "#9 b")]));

        // Act
        let body = questions(&subjects, Tier::Simple, 1, 10);

        // Assert
        assert_eq!(body["state"]["proposed_tier"], "simple");
        assert_eq!(body["state"]["evidence"]["lines_changed"], 10);
        assert_eq!(body["state"]["issue_text"]["tier_9"], "#9 b");
        let tier = &body["questions"]["tier_7"];
        assert_eq!(tier["type"], "choice");
        let text = tier["instructions"].as_str().unwrap();
        assert!(text.contains("single-file <50 lines") && text.ends_with("issue_text.tier_7`."));
        assert_eq!(tier["criteria"].as_object().unwrap().len(), 3);
        assert_eq!(body["questions"].as_object().unwrap().len(), 2);
    }

    fn labelled(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(l, t)| (l.to_string(), t.to_string()))
            .collect()
    }

    #[test]
    fn a_task_gets_its_own_tier_task_question() {
        // Arrange
        let subjects = subjects(labelled(&[("7", "#7 a"), ("task", "task\n\nfix x")]));

        // Act
        let body = questions(&subjects, Tier::Simple, 1, 10);

        // Assert
        assert_eq!(body["state"]["issue_text"]["tier_task"], "task\n\nfix x");
        assert_eq!(body["questions"].as_object().unwrap().len(), 2);
    }

    #[test]
    fn a_session_without_snapshots_gets_one_tier_question() {
        // Arrange / Act
        let subjects = subjects(vec![]);

        // Assert
        assert_eq!(subjects, [("tier".to_string(), String::new())]);
    }

    #[test]
    fn the_highest_per_issue_tier_wins() {
        // Arrange
        let answers = [answer("confirm", Some(0.9)), answer("promote", Some(0.9))];

        // Act
        let best = highest(Tier::Medium, &answers);

        // Assert
        assert_eq!(
            best.map(|(t, d, _)| (t, d)),
            Some((Tier::Complex, "promote"))
        );
    }

    #[test]
    fn a_missing_per_issue_answer_falls_back() {
        // Arrange
        let subjects = subjects(labelled(&[("7", ""), ("9", "")]));
        let answers = json!({"tier_7": {"choice": "confirm"}});

        // Act / Assert
        assert_eq!(parse(&answers, &subjects), None);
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
        assert!(streak(Tier::Simple, &log));
        assert!(streak(Tier::Medium, &log));
        assert!(!streak(Tier::Complex, &log));
    }

    #[test]
    fn nineteen_confirms_do_not_skip() {
        // Arrange
        let log = rows(&["confirm"; 19]);

        // Act / Assert
        assert!(!streak(Tier::Simple, &log));
    }

    #[test]
    fn streak_ignores_interleaved_handoff_rows() {
        // Arrange: 20 confirm tier rows, each followed by a dozen handoff rows
        let mut log = Vec::new();
        for _ in 0..20 {
            log.push(json!({"stage": "tier", "gate_decision": "confirm", "fallback": false}));
            for _ in 0..12 {
                log.push(json!({
                    "stage": "handoff", "handoff": "plan", "ok": true, "fields": []
                }));
            }
        }

        // Act / Assert
        assert!(streak(Tier::Simple, &log));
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
        assert!(!streak(Tier::Simple, &log));
        assert!(!streak(Tier::Simple, &broken));
    }
}

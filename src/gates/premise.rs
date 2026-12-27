// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate premise` (SPEC §5).
//!
//! Payload, mapping, stop rules and fallback are ported from the coder skill:
//! `references/gates.md` (Premise gate) and `premise-gate.schema.json`
//! `x-gate-rules` (`question`, `stop_rule`, `never_create_stop`,
//! `disagreement_rule`, `fallback`).

use serde::Serialize;
use serde_json::{Value, json};

use super::{Ctx, Report, issue_field};
use crate::{Code, Outcome, handoff::Stage};

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 2;
/// `x-gate-rules.stop_threshold`.
const STOP_THRESHOLD: f64 = 0.3;
/// `x-gate-rules.disagreement_threshold`.
const DISAGREEMENT_THRESHOLD: f64 = 0.3;
/// `x-gate-rules.question`, verbatim.
const QUESTION: &str = "Is the issue's premise consistent with this evidence?";
const DIRECTION: &str = "Which direction does the evidence support?";
const PROCEED: &str = "premise sound";
const DEVIATE: &str = "a materially better mechanism or outcome exists";
/// `issue_risk` when GUARD did not run.
const NONE_FOUND: &str = "none found";

/// Premise verdict, scout's or post-softening.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Sound,
    Diverges,
    Falsified,
    Blocked,
}

/// The judge's answers: `premise_consistent` noul and `direction` choice.
#[derive(Debug, PartialEq)]
pub struct Answer {
    consistent: f64,
    direction: String,
}

impl Answer {
    /// Both arms present and in range, else `None` (fallback).
    fn parse(answers: &Value) -> Option<Answer> {
        let consistent = answers["premise_consistent"]["noul"]
            .as_f64()
            .filter(|n| (0.0..=1.0).contains(n))?;
        let direction = answers["direction"]["choice"].as_str()?;
        ["proceed", "proceed_with_deviation"]
            .contains(&direction)
            .then(|| Answer {
                consistent,
                direction: direction.to_string(),
            })
    }
}

/// Scout's verdict from `premise.need` and `premise.now`: falsified, then
/// blocked, then the need verdict. `None` on any unknown verdict string.
pub fn propose(scout: &Value) -> Option<Verdict> {
    let premise = &scout["premise"];
    match (
        premise["need"]["verdict"].as_str(),
        premise["now"]["verdict"].as_str(),
    ) {
        (Some("falsified"), _) => Some(Verdict::Falsified),
        (_, Some("blocked")) => Some(Verdict::Blocked),
        (Some("diverges"), _) => Some(Verdict::Diverges),
        (Some("sound"), Some("ready")) => Some(Verdict::Sound),
        _ => None,
    }
}

/// The skill's `{state, questions}` payload; without GUARD `issue_risk` is "none found".
pub fn questions(scout: &Value, guard: Option<&Value>, issue_ask: &str) -> Value {
    let (need, now) = (&scout["premise"]["need"], &scout["premise"]["now"]);
    let issue_risk = guard
        .map(|g| g["issue_risk"]["outcome_alternative"].clone())
        .unwrap_or_else(|| json!(NONE_FOUND));
    json!({
        "state": {
            "outcome": need["outcome"],
            "evidence": need["evidence"],
            "consumer": need["consumer"],
            "preconditions": now["preconditions"],
            "issue_ask": issue_ask,
            "issue_risk": issue_risk,
        },
        "questions": {
            "premise_consistent": { "type": "noul", "instructions": QUESTION },
            "direction": {
                "type": "choice",
                "instructions": DIRECTION,
                "criteria": { "proceed": PROCEED, "proceed_with_deviation": DEVIATE },
            }
        }
    })
}

/// Stop rules, decided by the noul arm only: scout falsified/blocked stops at
/// noul <= 0.3, else softens to diverges; scout sound or diverges proceeds. On
/// sound, noul <= 0.3 or a `proceed_with_deviation` choice is a disagreement.
/// Returns `(verdict, decision, disagreement)`.
pub fn decide(proposed: Verdict, consistent: f64, deviates: bool) -> (Verdict, &'static str, bool) {
    match proposed {
        Verdict::Falsified | Verdict::Blocked if consistent <= STOP_THRESHOLD => {
            (proposed, "stop", false)
        }
        Verdict::Falsified | Verdict::Blocked => (Verdict::Diverges, "soften", false),
        Verdict::Sound => (
            proposed,
            "proceed",
            consistent <= DISAGREEMENT_THRESHOLD || deviates,
        ),
        Verdict::Diverges => (proposed, "proceed", false),
    }
}

/// Fallback: scout's verdict stands.
pub fn fallback(proposed: Verdict) -> (Verdict, &'static str) {
    match proposed {
        Verdict::Falsified | Verdict::Blocked => (proposed, "stop"),
        _ => (proposed, "proceed"),
    }
}

/// Runs `hwo gate premise`: one Clef call, else fallback; `stop` exits 1.
/// Scout is required; guard is optional (absent when GUARD did not run).
pub fn run(ctx: &Ctx) -> Result<Outcome, Outcome> {
    let scout = ctx.require(Stage::Scout)?;
    let guard = ctx.handoff(Stage::Guard)?;
    let issues = ctx.issues(&[]);
    let text = ctx.issue_text(&issues)?;
    let Some(proposed) = propose(&scout) else {
        return Err(Outcome::fail(
            Code::Invalid,
            "invalid verdict",
            "re-spawn coder-scout: premise.need.verdict must be sound|diverges|falsified and premise.now.verdict must be ready|blocked",
        ));
    };
    // A `sound` or `diverges` scout proceeds whatever the noul answers: skip the call.
    let (verdict, decision, disagreement, answer, answers, error) =
        if matches!(proposed, Verdict::Sound | Verdict::Diverges) {
            let (verdict, decision) = fallback(proposed);
            (verdict, decision, false, None, Value::Null, None)
        } else {
            let (answer, answers, error) = ctx.judged(
                &questions(&scout, guard.as_ref(), &text),
                Answer::parse,
                "a valid `premise_consistent` noul and `direction` choice",
            );
            let (verdict, decision, disagreement) = match &answer {
                Some(answer) => decide(
                    proposed,
                    answer.consistent,
                    answer.direction == "proceed_with_deviation",
                ),
                None => {
                    let (verdict, decision) = fallback(proposed);
                    (verdict, decision, false)
                }
            };
            (verdict, decision, disagreement, answer, answers, error)
        };
    let row = json!({
        "issue": issue_field(&issues),
        "verdict": verdict,
        "direction": answer.as_ref().map(|a| a.direction.clone()),
        "consistent": answer.as_ref().map(|a| a.consistent),
        "gate_decision": decision,
        "wording_version": WORDING_VERSION,
    });
    Report {
        gate: "premise",
        stop: decision == "stop",
        decision,
        proposal: json!(proposed),
        answers,
        error,
        disagreement,
        extra: json!({ "verdict": verdict }),
    }
    .emit(ctx, row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scout(need: &str, now: &str) -> Value {
        json!({"premise": {
            "need": {"verdict": need, "outcome": "o", "evidence": ["a.rs:1"], "consumer": "c"},
            "now": {"verdict": now, "preconditions": ["p: verified"]},
        }})
    }

    #[test]
    fn propose_ranks_falsified_then_blocked_then_need() {
        // Arrange
        let cases = [
            (("falsified", "blocked"), Some(Verdict::Falsified)),
            (("sound", "blocked"), Some(Verdict::Blocked)),
            (("diverges", "ready"), Some(Verdict::Diverges)),
            (("sound", "ready"), Some(Verdict::Sound)),
        ];

        // Act / Assert
        for ((need, now), expected) in cases {
            assert_eq!(propose(&scout(need, now)), expected, "{need}/{now}");
        }
    }

    #[test]
    fn propose_yields_none_on_an_unknown_verdict_string() {
        // Arrange / Act / Assert
        assert_eq!(propose(&scout("proceed", "ready")), None);
    }

    #[test]
    fn falsified_or_blocked_stops_at_or_below_threshold() {
        // Arrange / Act / Assert
        assert_eq!(
            decide(Verdict::Falsified, 0.3, false),
            (Verdict::Falsified, "stop", false)
        );
        assert_eq!(
            decide(Verdict::Blocked, 0.1, false),
            (Verdict::Blocked, "stop", false)
        );
    }

    #[test]
    fn falsified_or_blocked_softens_above_threshold() {
        // Arrange / Act / Assert
        assert_eq!(
            decide(Verdict::Falsified, 0.31, false),
            (Verdict::Diverges, "soften", false)
        );
        assert_eq!(
            decide(Verdict::Blocked, 0.9, false),
            (Verdict::Diverges, "soften", false)
        );
    }

    #[test]
    fn sound_proceeds_regardless_and_low_noul_is_disagreement() {
        // Arrange / Act / Assert
        assert_eq!(
            decide(Verdict::Sound, 0.9, false),
            (Verdict::Sound, "proceed", false)
        );
        assert_eq!(
            decide(Verdict::Sound, 0.3, false),
            (Verdict::Sound, "proceed", true)
        );
        assert_eq!(
            decide(Verdict::Diverges, 0.0, false),
            (Verdict::Diverges, "proceed", false)
        );
    }

    #[test]
    fn deviation_choice_on_sound_is_disagreement_only() {
        // Arrange / Act / Assert
        assert_eq!(
            decide(Verdict::Sound, 0.9, true),
            (Verdict::Sound, "proceed", true)
        );
        assert_eq!(
            decide(Verdict::Diverges, 0.9, true),
            (Verdict::Diverges, "proceed", false)
        );
        assert_eq!(
            decide(Verdict::Falsified, 0.1, true),
            (Verdict::Falsified, "stop", false)
        );
    }

    #[test]
    fn fallback_lets_the_scout_verdict_stand() {
        // Arrange / Act / Assert
        assert_eq!(fallback(Verdict::Sound), (Verdict::Sound, "proceed"));
        assert_eq!(fallback(Verdict::Diverges), (Verdict::Diverges, "proceed"));
        assert_eq!(fallback(Verdict::Falsified), (Verdict::Falsified, "stop"));
        assert_eq!(fallback(Verdict::Blocked), (Verdict::Blocked, "stop"));
    }

    #[test]
    fn parse_requires_both_arms() {
        // Arrange
        let good = json!({"premise_consistent": {"noul": 0.2},
            "direction": {"choice": "proceed_with_deviation", "confidence": 0.7}});
        let no_noul = json!({"direction": {"choice": "proceed"}});
        let bad_choice =
            json!({"premise_consistent": {"noul": 0.2}, "direction": {"choice": "stop"}});

        // Act
        let parsed = Answer::parse(&good).unwrap();

        // Assert
        assert_eq!(parsed.consistent, 0.2);
        assert_eq!(parsed.direction, "proceed_with_deviation");
        assert_eq!(Answer::parse(&no_noul), None);
        assert_eq!(Answer::parse(&bad_choice), None);
    }

    #[test]
    fn questions_follow_the_skill_payload() {
        // Arrange
        let guard = json!({"issue_risk": {"outcome_alternative": "drop X"}});

        // Act
        let with_guard = questions(&scout("sound", "ready"), Some(&guard), "#9 ask");
        let without = questions(&scout("sound", "ready"), None, "#9 ask");

        // Assert
        let state = &with_guard["state"];
        assert_eq!(state["outcome"], "o");
        assert_eq!(state["evidence"], json!(["a.rs:1"]));
        assert_eq!(state["preconditions"], json!(["p: verified"]));
        assert_eq!(state["issue_ask"], "#9 ask");
        assert_eq!(state["issue_risk"], "drop X");
        assert_eq!(without["state"]["issue_risk"], "none found");
        let q = &with_guard["questions"];
        assert_eq!(q["premise_consistent"]["instructions"], QUESTION);
        assert_eq!(q["direction"]["criteria"].as_object().unwrap().len(), 2);
    }
}

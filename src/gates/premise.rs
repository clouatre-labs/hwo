// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate premise` (SPEC §5).
//!
//! Question, stop threshold and fallback come from the coder skill; hwo is
//! their single source.

use serde::Serialize;
use serde_json::{Value, json};

use super::{Ctx, Report, issue_field};
use crate::{Code, Outcome, handoff::Stage};

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 4;
/// `x-gate-rules.stop_threshold`.
const STOP_THRESHOLD: f64 = 0.3;
/// `x-gate-rules.question`, verbatim.
const QUESTION: &str = "Is the issue's premise consistent with this evidence?";
/// `criteria` for the `premise_consistent` noul.
const TRUE_CRITERION: &str = "the issue's premise is consistent with the cited evidence";
/// `criteria` for the `premise_consistent` noul.
const FALSE_CRITERION: &str = "the evidence contradicts the premise or does not bear on it";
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

/// The judge's answer: the `premise_consistent` noul.
#[derive(Debug, PartialEq)]
pub struct Answer {
    consistent: f64,
}

impl Answer {
    /// Noul present and in range, else `None` (fallback); residual keys ignored.
    fn parse(answers: &Value) -> Option<Answer> {
        let consistent = answers["premise_consistent"]["noul"]
            .as_f64()
            .filter(|n| (0.0..=1.0).contains(n))?;
        Some(Answer { consistent })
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
            "premise_consistent": {
                "type": "noul",
                "instructions": QUESTION,
                "criteria": { "true": TRUE_CRITERION, "false": FALSE_CRITERION },
            }
        }
    })
}

/// Stop rules, decided by the noul arm only: scout falsified/blocked stops at
/// noul <= 0.3, else softens to diverges; scout sound or diverges proceeds.
/// Returns `(verdict, decision)`.
pub fn decide(proposed: Verdict, consistent: f64) -> (Verdict, &'static str) {
    match proposed {
        Verdict::Falsified | Verdict::Blocked if consistent <= STOP_THRESHOLD => (proposed, "stop"),
        Verdict::Falsified | Verdict::Blocked => (Verdict::Diverges, "soften"),
        Verdict::Sound | Verdict::Diverges => (proposed, "proceed"),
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
    let (verdict, decision, answer, answers, input_tokens, error) =
        if matches!(proposed, Verdict::Sound | Verdict::Diverges) {
            let (verdict, decision) = fallback(proposed);
            (verdict, decision, None, Value::Null, None, None)
        } else {
            let (answer, answers, input_tokens, error) = ctx.judged(
                &questions(&scout, guard.as_ref(), &text),
                Answer::parse,
                "a valid `premise_consistent` noul",
            );
            let (verdict, decision) = match &answer {
                Some(answer) => decide(proposed, answer.consistent),
                None => fallback(proposed),
            };
            (verdict, decision, answer, answers, input_tokens, error)
        };
    let row = json!({
        "issue": issue_field(&issues),
        "verdict": verdict,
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
        disagreement: None,
        input_tokens,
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
            decide(Verdict::Falsified, 0.3),
            (Verdict::Falsified, "stop")
        );
        assert_eq!(decide(Verdict::Blocked, 0.1), (Verdict::Blocked, "stop"));
    }

    #[test]
    fn falsified_or_blocked_softens_above_threshold() {
        // Arrange / Act / Assert
        assert_eq!(
            decide(Verdict::Falsified, 0.31),
            (Verdict::Diverges, "soften")
        );
        assert_eq!(decide(Verdict::Blocked, 0.9), (Verdict::Diverges, "soften"));
    }

    #[test]
    fn sound_or_diverges_proceeds_whatever_the_answers() {
        // Arrange / Act / Assert
        assert_eq!(decide(Verdict::Sound, 0.9), (Verdict::Sound, "proceed"));
        assert_eq!(decide(Verdict::Sound, 0.3), (Verdict::Sound, "proceed"));
        assert_eq!(
            decide(Verdict::Diverges, 0.0),
            (Verdict::Diverges, "proceed")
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
    fn parse_reads_only_the_noul() {
        // Arrange
        let good = json!({"premise_consistent": {"noul": 0.2}});
        let residual = json!({"premise_consistent": {"noul": 0.2},
            "direction": {"choice": "proceed_with_deviation", "confidence": 0.7}});
        let no_noul = json!({"direction": {"choice": "proceed"}});
        let out_of_range = json!({"premise_consistent": {"noul": 1.5}});

        // Act
        let parsed = Answer::parse(&good).unwrap();

        // Assert
        assert_eq!(parsed, Answer { consistent: 0.2 });
        assert_eq!(Answer::parse(&residual), Some(parsed));
        assert_eq!(Answer::parse(&no_noul), None);
        assert_eq!(Answer::parse(&out_of_range), None);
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
        assert_eq!(q["premise_consistent"]["criteria"]["true"], TRUE_CRITERION);
        assert_eq!(
            q["premise_consistent"]["criteria"]["false"],
            FALSE_CRITERION
        );
        assert_eq!(q.as_object().unwrap().len(), 1);
        assert!(q.get("direction").is_none());
    }
}

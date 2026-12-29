// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate premise` (SPEC §5).
//!
//! A `blocked` scout stops and a `sound` or `diverges` one proceeds; a
//! `falsified` one asks the judge whether work is left. hwo is the single
//! source of the question and thresholds.

use serde::Serialize;
use serde_json::{Value, json};

use super::{Ctx, Report, issue_field};
use crate::{Code, Outcome, handoff::Stage};

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 5;
/// `work_left` at or above this: a falsified scout proceeds.
const PROCEED_THRESHOLD: f64 = 0.75;
/// `work_left` at or below this: a falsified scout closes.
const CLOSE_THRESHOLD: f64 = 0.25;
/// `instructions` for the `work_left` noul.
const QUESTION: &str =
    "The issue's stated premise is false. Is a change still needed to reach `outcome`?";
/// `criteria` for the `work_left` noul.
const TRUE_CRITERION: &str = "`outcome` is not reached today and someone needs it, for example the reported cause is wrong but the failure is real";
/// `criteria` for the `work_left` noul.
const FALSE_CRITERION: &str = "`outcome` is already reached or nobody needs it, for example the option already exists and is tested";
/// `issue_risk` when GUARD did not run.
const NONE_FOUND: &str = "none found";

/// Premise verdict, scout's or the gate's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Sound,
    Diverges,
    Falsified,
    Blocked,
}

/// Scout's verdict from `premise.need` and `premise.now`: blocked, then
/// falsified, then the need verdict. `None` on any unknown verdict string.
pub fn propose(scout: &Value) -> Option<Verdict> {
    let premise = &scout["premise"];
    match (
        premise["need"]["verdict"].as_str(),
        premise["now"]["verdict"].as_str(),
    ) {
        (_, Some("blocked")) => Some(Verdict::Blocked),
        (Some("falsified"), _) => Some(Verdict::Falsified),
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
            "recommendation": scout["recommendation"],
        },
        "questions": {
            "work_left": {
                "type": "noul",
                "instructions": QUESTION,
                "criteria": { "true": TRUE_CRITERION, "false": FALSE_CRITERION },
            }
        }
    })
}

/// Blocked stops; sound or diverges proceeds; falsified follows `work_left`,
/// and rechecks between the thresholds or without an answer.
/// Returns `(verdict, decision)`.
pub fn decide(proposed: Verdict, work_left: Option<f64>) -> (Verdict, &'static str) {
    match (proposed, work_left) {
        (Verdict::Blocked, _) => (proposed, "stop"),
        (Verdict::Sound | Verdict::Diverges, _) => (proposed, "proceed"),
        (Verdict::Falsified, Some(n)) if n >= PROCEED_THRESHOLD => (Verdict::Diverges, "proceed"),
        (Verdict::Falsified, Some(n)) if n <= CLOSE_THRESHOLD => (proposed, "close"),
        (Verdict::Falsified, _) => (proposed, "recheck"),
    }
}

/// The `work_left` noul, present and in range.
fn parse(answers: &Value) -> Option<f64> {
    answers["work_left"]["noul"]
        .as_f64()
        .filter(|n| (0.0..=1.0).contains(n))
}

/// Runs `hwo gate premise`: one Clef call for a `falsified` scout; any decision
/// but `proceed` exits 1. Scout is required; guard is optional (absent when
/// GUARD did not run).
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
    let (work_left, answers, input_tokens, error) = if proposed == Verdict::Falsified {
        ctx.judged(
            &questions(&scout, guard.as_ref(), &text),
            parse,
            "a valid `work_left` noul",
        )
    } else {
        (None, Value::Null, None, None)
    };
    let (verdict, decision) = decide(proposed, work_left);
    let row = json!({
        "issue": issue_field(&issues),
        "verdict": verdict,
        "work_left": work_left,
        "gate_decision": decision,
        "wording_version": WORDING_VERSION,
    });
    Report {
        gate: "premise",
        stop: decision != "proceed",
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
        json!({"recommendation": "r", "premise": {
            "need": {"verdict": need, "outcome": "o", "evidence": ["a.rs:1"], "consumer": "c"},
            "now": {"verdict": now, "preconditions": ["p: verified"]},
        }})
    }

    #[test]
    fn propose_ranks_blocked_then_falsified_then_need() {
        // Arrange
        let cases = [
            (("falsified", "blocked"), Some(Verdict::Blocked)),
            (("sound", "blocked"), Some(Verdict::Blocked)),
            (("falsified", "ready"), Some(Verdict::Falsified)),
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
    fn decide_bands_falsified_on_work_left_and_fixes_the_rest() {
        // Arrange
        use Verdict::{Blocked, Diverges, Falsified, Sound};
        let cases = [
            (Falsified, Some(0.9), (Diverges, "proceed")),
            (Falsified, Some(0.75), (Diverges, "proceed")),
            (Falsified, Some(0.5), (Falsified, "recheck")),
            (Falsified, Some(0.25), (Falsified, "close")),
            (Falsified, Some(0.1), (Falsified, "close")),
            (Falsified, None, (Falsified, "recheck")),
            (Blocked, None, (Blocked, "stop")),
            (Sound, None, (Sound, "proceed")),
            (Diverges, None, (Diverges, "proceed")),
        ];

        // Act / Assert
        for (proposed, work_left, expected) in cases {
            assert_eq!(
                decide(proposed, work_left),
                expected,
                "{proposed:?}/{work_left:?}"
            );
        }
    }

    #[test]
    fn parse_reads_the_noul_in_range_only() {
        // Arrange
        let good = json!({"work_left": {"noul": 0.2}});
        let absent = json!({"direction": {"choice": "proceed"}});
        let out_of_range = json!({"work_left": {"noul": 1.5}});

        // Act / Assert
        assert_eq!(parse(&good), Some(0.2));
        assert_eq!(parse(&absent), None);
        assert_eq!(parse(&out_of_range), None);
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
        assert_eq!(state["recommendation"], "r");
        assert_eq!(without["state"]["issue_risk"], "none found");
        let q = &with_guard["questions"];
        assert_eq!(q["work_left"]["instructions"], QUESTION);
        assert_eq!(q["work_left"]["criteria"]["true"], TRUE_CRITERION);
        assert_eq!(q["work_left"]["criteria"]["false"], FALSE_CRITERION);
        assert_eq!(q.as_object().unwrap().len(), 1);
    }
}

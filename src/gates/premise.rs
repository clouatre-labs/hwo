// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate premise` (SPEC §5).
//!
//! Payload, mapping, stop rules and fallback are ported from the coder skill:
//! `references/gates.md` (Premise gate) and `premise-gate.schema.json`
//! `x-gate-rules` (`question`, `stop_rule`, `never_create_stop`,
//! `disagreement_rule`, `fallback`).

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};

use super::tier::{issue_field, issue_text};
use super::{Report, ask};
use crate::handoff::{self, Stage};
use crate::{Code, Outcome, session};

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 1;
/// `x-gate-rules.stop_threshold`.
const STOP_THRESHOLD: f64 = 0.3;
/// `x-gate-rules.disagreement_threshold`.
const DISAGREEMENT_THRESHOLD: f64 = 0.3;
/// `x-gate-rules.question`, verbatim.
const QUESTION: &str = "Is the issue's premise consistent with this evidence?";
const DIRECTION: &str = "Which direction does the evidence support?";
const PROCEED: &str = "premise sound";
const DEVIATE: &str = "a materially better mechanism or outcome exists";
/// `issue_risk` when GUARD did not run (medium tier).
const NONE_FOUND: &str = "none found";
const SCOUT_FILE: &str = "01a-research-scout.json";
const GUARD_FILE: &str = "01b-research-guard.json";

#[derive(clap::Args)]
pub struct Args {
    /// Session id; inferred when the cwd is inside .worktrees/<id>
    #[arg(long)]
    session: Option<u64>,
}

/// Premise verdict, scout's or post-softening.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Sound,
    Diverges,
    Falsified,
    Blocked,
}

/// The judge's answers: `premise_consistent` noul and `verdict` choice.
#[derive(Debug, PartialEq)]
pub struct Answer {
    consistent: f64,
    choice: String,
}

impl Answer {
    /// Both arms present and in range, else `None` (fallback).
    fn parse(answers: &Value) -> Option<Answer> {
        let consistent = answers["premise_consistent"]["noul"]
            .as_f64()
            .filter(|n| (0.0..=1.0).contains(n))?;
        let choice = answers["verdict"]["choice"].as_str()?;
        ["proceed", "proceed_with_deviation"]
            .contains(&choice)
            .then(|| Answer {
                consistent,
                choice: choice.to_string(),
            })
    }
}

/// Scout's verdict from `premise.need` and `premise.now`: falsified, then
/// blocked, then the need verdict.
pub fn propose(scout: &Value) -> Verdict {
    let premise = &scout["premise"];
    match (
        premise["need"]["verdict"].as_str(),
        premise["now"]["verdict"].as_str(),
    ) {
        (Some("falsified"), _) => Verdict::Falsified,
        (_, Some("blocked")) => Verdict::Blocked,
        (Some("diverges"), _) => Verdict::Diverges,
        _ => Verdict::Sound,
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
            "verdict": {
                "type": "choice",
                "instructions": DIRECTION,
                "criteria": { "proceed": PROCEED, "proceed_with_deviation": DEVIATE },
            }
        }
    })
}

/// Stop rules, decided by the noul arm only: scout falsified/blocked stops at
/// noul <= 0.3, else softens to diverges; scout sound or diverges proceeds, and
/// noul <= 0.3 on sound is a disagreement. Returns `(verdict, decision, disagreement)`.
pub fn decide(proposed: Verdict, consistent: f64) -> (Verdict, &'static str, bool) {
    match proposed {
        Verdict::Falsified | Verdict::Blocked if consistent <= STOP_THRESHOLD => {
            (proposed, "stop", false)
        }
        Verdict::Falsified | Verdict::Blocked => (Verdict::Diverges, "soften", false),
        Verdict::Sound => (proposed, "proceed", consistent <= DISAGREEMENT_THRESHOLD),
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

/// The validated `<name>` handoff in `file`; `None` when absent, exit 2 when invalid.
fn load(dir: &Path, stage: Stage, name: &str, file: &str) -> Result<Option<Value>, Outcome> {
    let path = dir.join(file);
    let invalid = |reason: String| Outcome::Fail {
        code: Code::Invalid,
        error: "invalid".to_string(),
        hint: format!("{reason}; fix it and rerun `hwo handoff check {name}`"),
    };
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Outcome::Fail {
                code: Code::Unavailable,
                error: format!("cannot read {}: {e}", path.display()),
                hint: "check permissions on the session dir".to_string(),
            });
        }
    };
    let value: Value =
        serde_json::from_str(&text).map_err(|e| invalid(format!("file is not JSON: {e}")))?;
    handoff::validate(stage, &value).map_err(invalid)?;
    Ok(Some(value))
}

/// Scout (required) and guard (optional, absent at medium tier).
fn handoffs(dir: &Path) -> Result<(Value, Option<Value>), Outcome> {
    let scout = load(dir, Stage::Scout, "scout", SCOUT_FILE)?.ok_or_else(|| Outcome::Fail {
        code: Code::Invalid,
        error: "missing".to_string(),
        hint: format!(
            "{} not found; re-spawn coder-scout to write it",
            dir.join(SCOUT_FILE).display()
        ),
    })?;
    Ok((scout, load(dir, Stage::Guard, "guard", GUARD_FILE)?))
}

/// Runs `hwo gate premise`: one Clef call, else fallback; `stop` exits 1.
pub fn run(args: &Args) -> Outcome {
    let (_, session) = match session::resolve(args.session) {
        Ok(found) => found,
        Err(outcome) => return outcome,
    };
    let (scout, guard) = match handoffs(&session.dir) {
        Ok(loaded) => loaded,
        Err(outcome) => return outcome,
    };
    let issues = session.issues();
    let text = match issue_text(&session.dir, &issues) {
        Ok(text) => text,
        Err(outcome) => return outcome,
    };
    let proposed = propose(&scout);
    let (answer, answers, error) =
        match ask(&questions(&scout, guard.as_ref(), &text)).and_then(|answers| {
            Answer::parse(&answers)
                .map(|a| (a, answers))
                .ok_or_else(|| {
                    "answer lacks a valid `premise_consistent` noul or `verdict` choice".to_string()
                })
        }) {
            Ok((answer, answers)) => (Some(answer), answers, None),
            Err(error) => (None, Value::Null, Some(error)),
        };
    let (verdict, decision, disagreement) = match &answer {
        Some(answer) => decide(proposed, answer.consistent),
        None => {
            let (verdict, decision) = fallback(proposed);
            (verdict, decision, false)
        }
    };
    let row = json!({
        "issue": issue_field(&issues),
        "verdict": verdict,
        "proposed_verdict": answer.as_ref().map(|a| a.choice.clone()),
        "consistent": answer.as_ref().map(|a| a.consistent),
        "gate_decision": decision,
        "wording_version": WORDING_VERSION,
    });
    Report {
        gate: "premise",
        code: if decision == "stop" {
            Code::Decision
        } else {
            Code::Ok
        },
        decision,
        proposal: json!(proposed),
        answers,
        error,
        disagreement,
        extra: json!({ "verdict": verdict }),
    }
    .emit(row)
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
            (("falsified", "blocked"), Verdict::Falsified),
            (("sound", "blocked"), Verdict::Blocked),
            (("diverges", "ready"), Verdict::Diverges),
            (("sound", "ready"), Verdict::Sound),
        ];

        // Act / Assert
        for ((need, now), expected) in cases {
            assert_eq!(propose(&scout(need, now)), expected, "{need}/{now}");
        }
    }

    #[test]
    fn falsified_or_blocked_stops_at_or_below_threshold() {
        // Arrange / Act / Assert
        assert_eq!(
            decide(Verdict::Falsified, 0.3),
            (Verdict::Falsified, "stop", false)
        );
        assert_eq!(
            decide(Verdict::Blocked, 0.1),
            (Verdict::Blocked, "stop", false)
        );
    }

    #[test]
    fn falsified_or_blocked_softens_above_threshold() {
        // Arrange / Act / Assert
        assert_eq!(
            decide(Verdict::Falsified, 0.31),
            (Verdict::Diverges, "soften", false)
        );
        assert_eq!(
            decide(Verdict::Blocked, 0.9),
            (Verdict::Diverges, "soften", false)
        );
    }

    #[test]
    fn sound_proceeds_regardless_and_low_noul_is_disagreement() {
        // Arrange / Act / Assert
        assert_eq!(
            decide(Verdict::Sound, 0.9),
            (Verdict::Sound, "proceed", false)
        );
        assert_eq!(
            decide(Verdict::Sound, 0.3),
            (Verdict::Sound, "proceed", true)
        );
        assert_eq!(
            decide(Verdict::Diverges, 0.0),
            (Verdict::Diverges, "proceed", false)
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
            "verdict": {"choice": "proceed_with_deviation", "confidence": 0.7}});
        let no_noul = json!({"verdict": {"choice": "proceed"}});
        let bad_choice =
            json!({"premise_consistent": {"noul": 0.2}, "verdict": {"choice": "stop"}});

        // Act
        let parsed = Answer::parse(&good).unwrap();

        // Assert
        assert_eq!(parsed.consistent, 0.2);
        assert_eq!(parsed.choice, "proceed_with_deviation");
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
        assert_eq!(q["verdict"]["criteria"].as_object().unwrap().len(), 2);
    }
}

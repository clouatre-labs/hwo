// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate plan` (SPEC §5).
//!
//! Fact rule, question wording, stop rules, fallback and trigger patterns are
//! ported from the coder skill: `references/gates.md` (Plan-completeness gate)
//! and `premise-gate.schema.json` `x-gate-rules.plan_completeness`.

use serde_json::{Value, json};

use super::{Ctx, Report, issue_field};
use crate::Outcome;
use crate::handoff::Stage;

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 1;
/// `x-gate-rules.plan_completeness.disagreement_threshold`.
const DISAGREEMENT_THRESHOLD: f64 = 0.3;
/// `x-gate-rules.plan_completeness.question`, verbatim.
const QUESTION: &str = "Is every externally-observable fact in this plan either verbatim in the issue text or explicitly marked as a grounded decision?";
const CHOICE: &str = "Which way does the evidence go?";
const COMPLETE: &str = "every fact passes the fact_rule";
const INCOMPLETE: &str = "at least one fact fails";
/// `x-gate-rules.plan_completeness.trigger_patterns`, verbatim.
const TRIGGER_PATTERNS: [&str; 6] = [
    "model id",
    "model name",
    "pinned model",
    "api key",
    "env var",
    "base url",
];

#[derive(clap::Args)]
pub struct Args {
    /// Issue whose snapshot issue-<N>.json holds the facts' text (repeatable); default: every snapshot
    #[arg(long = "issue")]
    issues: Vec<u64>,
}

/// A fact passes iff `value` is non-empty AND (`source == "grounded"` OR
/// (`source == "issue"` AND `value` appears verbatim in the issue text)).
pub fn passes(fact: &Value, issue_text: &str) -> bool {
    let value = fact["value"].as_str().unwrap_or("");
    !value.is_empty()
        && match fact["source"].as_str() {
            Some("grounded") => true,
            Some("issue") => issue_text.contains(value),
            _ => false,
        }
}

/// Mechanical proposal: `incomplete` with the failing or malformed facts;
/// absent or empty `external_facts`, or all facts passing, is `complete`.
pub fn propose(facts: &[Value], issue_text: &str) -> (&'static str, Vec<Value>) {
    let offending: Vec<Value> = facts
        .iter()
        .filter(|f| !passes(f, issue_text))
        .cloned()
        .collect();
    let proposal = if offending.is_empty() {
        "complete"
    } else {
        "incomplete"
    };
    (proposal, offending)
}

/// The `gates.md` request: `{state, questions}`.
pub fn questions(issue_text: &str, facts: &[Value], proposal: &str) -> Value {
    json!({
        "state": {
            "issue_text": issue_text,
            "external_facts": facts,
            "mechanical_proposal": proposal,
        },
        "questions": {
            "facts_traceable": { "type": "noul", "instructions": QUESTION },
            "completeness": {
                "type": "choice",
                "instructions": CHOICE,
                "criteria": { "complete": COMPLETE, "incomplete": INCOMPLETE },
            },
        }
    })
}

/// The judge's answers: the `completeness` choice and the `facts_traceable` noul.
#[derive(Debug, PartialEq)]
pub struct Answer {
    choice: &'static str,
    noul: Option<f64>,
}

impl Answer {
    /// `None` when the choice is absent or off the criteria.
    fn parse(answers: &Value) -> Option<Answer> {
        let choice = match answers["completeness"]["choice"].as_str()? {
            "complete" => "complete",
            "incomplete" => "incomplete",
            _ => return None,
        };
        Some(Answer {
            choice,
            noul: answers["facts_traceable"]["noul"].as_f64(),
        })
    }
}

/// Stop rules: mechanical `complete` proceeds regardless of the judge; a
/// mechanical `incomplete` softens to `proceed` iff the judge answers
/// `complete`, else (judge `incomplete` or fallback) it is `rework`.
pub fn decide(proposal: &str, answer: Option<&Answer>) -> &'static str {
    match (proposal, answer.map(|a| a.choice)) {
        ("complete", _) | (_, Some("complete")) => "proceed",
        _ => "rework",
    }
}

/// Surfaced at presentation: noul <= 0.3 on mechanical `complete`, or a
/// mechanical `incomplete` softened by the judge.
pub fn disagreement(proposal: &str, answer: Option<&Answer>) -> bool {
    match (proposal, answer) {
        ("complete", Some(a)) => a.noul.is_some_and(|n| n <= DISAGREEMENT_THRESHOLD),
        (_, Some(a)) => a.choice == "complete",
        _ => false,
    }
}

/// `pattern` occurs in `text` (ASCII case-insensitive) between word boundaries.
fn contains_word(text: &str, pattern: &str) -> bool {
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let text = text.to_ascii_lowercase();
    text.match_indices(pattern).any(|(i, m)| {
        !is_word(text[..i].chars().next_back()) && !is_word(text[i + m.len()..].chars().next())
    })
}

/// Undeclared-facts advisory: with no `external_facts`, the trigger patterns
/// found in `overview`, `steps[]` and `recommended_approach`; never a stop.
pub fn trigger_hits(plan: &Value, facts: &[Value]) -> Vec<&'static str> {
    if !facts.is_empty() {
        return Vec::new();
    }
    let steps = plan["steps"].as_array().into_iter().flatten();
    let texts: Vec<&str> = [&plan["overview"], &plan["recommended_approach"]]
        .into_iter()
        .chain(steps)
        .filter_map(Value::as_str)
        .collect();
    TRIGGER_PATTERNS
        .into_iter()
        .filter(|p| texts.iter().any(|t| contains_word(t, p)))
        .collect()
}

/// `external_facts` as `kind:value` pairs.
fn field_list(facts: &[Value]) -> Vec<String> {
    facts
        .iter()
        .map(|f| {
            let s = |k: &str| f[k].as_str().unwrap_or("").to_string();
            format!("{}:{}", s("kind"), s("value"))
        })
        .collect()
}

/// Runs `hwo gate plan`: mechanical proposal, one Clef call, else fallback.
pub fn run(ctx: &Ctx, args: &Args) -> Result<Outcome, Outcome> {
    let plan = ctx.require(Stage::Plan)?;
    let issues = ctx.issues(&args.issues);
    let text = ctx.issue_text(&issues)?;
    let facts = (plan["external_facts"].as_array().cloned()).unwrap_or_default();
    let (proposal, offending) = propose(&facts, &text);
    let hits = trigger_hits(&plan, &facts);
    // A mechanical `complete` proceeds whatever the judge answers: skip the call.
    let (answer, answers, error) = if proposal == "complete" {
        (None, Value::Null, None)
    } else {
        ctx.judged(
            &questions(&text, &facts, proposal),
            Answer::parse,
            "a valid `completeness` choice",
        )
    };
    let decision = decide(proposal, answer.as_ref());
    let row = json!({
        "issue": issue_field(&issues),
        "proposal": proposal,
        "field_list": field_list(&facts),
        "judge_answer": answer.as_ref().map(|a| a.choice),
        "noul": answer.as_ref().and_then(|a| a.noul),
        "gate_decision": decision,
        "undeclared_facts_warning": !hits.is_empty(),
        "trigger_hits": hits,
        "wording_version": WORDING_VERSION,
    });
    Report {
        gate: "plan_completeness",
        stop: decision == "rework",
        decision,
        proposal: json!(proposal),
        answers,
        error,
        disagreement: Some(disagreement(proposal, answer.as_ref())),
        extra: json!({
            "offending_facts": offending,
            "undeclared_facts_warning": !hits.is_empty(),
            "trigger_hits": hits,
        }),
    }
    .emit(ctx, row)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISSUE: &str = "#10 gate plan\n\nUse provider zai-coding.";

    fn answer(choice: &'static str, noul: Option<f64>) -> Answer {
        Answer { choice, noul }
    }

    #[test]
    fn grounded_or_verbatim_issue_facts_pass() {
        // Arrange
        let facts = [
            json!({"kind": "provider", "value": "zai-coding", "source": "issue"}),
            json!({"kind": "model", "value": "sonnet", "source": "grounded"}),
        ];

        // Act / Assert
        assert_eq!(propose(&facts, ISSUE), ("complete", vec![]));
        assert_eq!(propose(&[], ISSUE), ("complete", vec![]));
    }

    #[test]
    fn unverbatim_empty_or_malformed_facts_are_offending() {
        // Arrange
        let facts = [
            json!({"kind": "model", "value": "Zai-Coding", "source": "issue"}),
            json!({"kind": "env_var", "value": "", "source": "grounded"}),
            json!({"kind": "model", "value": "sonnet", "source": "scout"}),
            json!("model:sonnet"),
            json!({"kind": "provider", "value": "zai-coding", "source": "issue"}),
        ];

        // Act
        let (proposal, offending) = propose(&facts, ISSUE);

        // Assert
        assert_eq!(proposal, "incomplete");
        assert_eq!(offending, facts[..4]);
    }

    #[test]
    fn only_incomplete_confirmed_by_the_judge_reworks() {
        // Arrange
        let cases = [
            ("complete", Some(answer("complete", Some(0.9))), "proceed"),
            ("complete", Some(answer("incomplete", Some(0.1))), "proceed"),
            ("incomplete", Some(answer("complete", Some(0.9))), "proceed"),
            (
                "incomplete",
                Some(answer("incomplete", Some(0.1))),
                "rework",
            ),
        ];

        // Act / Assert
        for (proposal, answer, expected) in cases {
            assert_eq!(decide(proposal, answer.as_ref()), expected, "{answer:?}");
        }
    }

    #[test]
    fn fallback_keeps_the_mechanical_proposal() {
        // Arrange / Act / Assert
        assert_eq!(decide("complete", None), "proceed");
        assert_eq!(decide("incomplete", None), "rework");
        assert!(!disagreement("incomplete", None));
    }

    #[test]
    fn disagreement_follows_the_threshold_and_soften_rules() {
        // Arrange / Act / Assert
        assert!(disagreement(
            "complete",
            Some(&answer("complete", Some(0.3)))
        ));
        assert!(!disagreement(
            "complete",
            Some(&answer("complete", Some(0.31)))
        ));
        assert!(disagreement("incomplete", Some(&answer("complete", None))));
        assert!(!disagreement(
            "incomplete",
            Some(&answer("incomplete", None))
        ));
    }

    #[test]
    fn parse_reads_the_choice_and_rejects_unknown_ones() {
        // Arrange
        let good = json!({"facts_traceable": {"type": "noul", "noul": 0.8},
            "completeness": {"type": "choice", "choice": "incomplete"}});
        let bad = json!({"completeness": {"type": "choice", "choice": "maybe"}});

        // Act / Assert
        assert_eq!(Answer::parse(&good), Some(answer("incomplete", Some(0.8))));
        assert_eq!(Answer::parse(&bad), None);
    }

    #[test]
    fn questions_follow_the_skill_payload() {
        // Arrange / Act
        let body = questions(ISSUE, &[], "complete");

        // Assert
        assert_eq!(body["state"]["mechanical_proposal"], "complete");
        assert_eq!(
            body["questions"]["facts_traceable"]["instructions"],
            QUESTION
        );
        let choice = &body["questions"]["completeness"];
        assert_eq!(choice["type"], "choice");
        assert_eq!(choice["criteria"]["incomplete"], INCOMPLETE);
    }

    #[test]
    fn triggers_match_case_insensitive_whole_words_without_facts() {
        // Arrange
        let plan = json!({
            "overview": "Read the API Key from config.",
            "steps": ["Pin the model name", "rename the data model identity"],
            "recommended_approach": "set env variables; base urls stay",
        });
        let fact = [json!({"kind": "model", "value": "x", "source": "grounded"})];

        // Act / Assert
        assert_eq!(trigger_hits(&plan, &[]), ["model name", "api key"]);
        assert!(trigger_hits(&plan, &fact).is_empty());
    }

    #[test]
    fn field_list_pairs_kind_and_value() {
        // Arrange / Act / Assert
        assert_eq!(
            field_list(&[json!({"kind": "model", "value": "sonnet"}), json!(1)]),
            ["model:sonnet", ":"]
        );
    }
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate plan` (SPEC §5).
//!
//! Fact rule, question wording, stop rules and fallback come from the coder
//! skill; hwo is their single source.

use serde_json::{Value, json};

use super::{Ctx, Report, issue_field};
use crate::Outcome;
use crate::handoff::Stage;

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 2;
/// Minimum signed margin `p(complete) - p(incomplete)` for a soften. Issue-
/// pinned conservative round number; a live clef-2 probe on real criteria
/// shows wide margins (0.7643) and no recorded distributions refine it. The
/// nearest recorded kin is a cross-image choice margin distribution (150
/// nine-way margins, min 0.018 / median 0.9686 / p90 0.9892, bimodal; see
/// SPEC section 8) with different semantics (choice argmax gap, not signed
/// noul difference), so it does not calibrate this value.
const MARGIN: f64 = 0.10;
/// `x-gate-rules.plan_completeness.question`, verbatim.
const QUESTION: &str = "Is every externally-observable fact in this plan either verbatim in the issue text or explicitly marked as a grounded decision?";
const CHOICE: &str = "Which way does the evidence go?";
/// `criteria` for the `facts_traceable` noul.
const TRUE_CRITERION: &str =
    "every externally-observable fact passes the fact rule stated in `instructions`";
/// `criteria` for the `facts_traceable` noul.
const FALSE_CRITERION: &str = "at least one fact fails it";
const COMPLETE: &str = "every fact passes the fact_rule";
const INCOMPLETE: &str = "at least one fact fails";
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
            "facts_traceable": {
                "type": "noul",
                "instructions": QUESTION,
                "criteria": { "true": TRUE_CRITERION, "false": FALSE_CRITERION },
            },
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
    margin: Option<f64>,
}

impl Answer {
    /// `None` when the choice is absent or off the criteria. Missing or
    /// non-numeric probabilities pin the margin to `None` (never softens).
    fn parse(answers: &Value) -> Option<Answer> {
        let choice = match answers["completeness"]["choice"].as_str()? {
            "complete" => "complete",
            "incomplete" => "incomplete",
            _ => return None,
        };
        let probabilities = &answers["completeness"]["probabilities"];
        let margin = match (
            probabilities["complete"].as_f64(),
            probabilities["incomplete"].as_f64(),
        ) {
            (Some(complete), Some(incomplete)) => Some(complete - incomplete),
            _ => None,
        };
        Some(Answer {
            choice,
            noul: answers["facts_traceable"]["noul"].as_f64(),
            margin,
        })
    }

    /// A `complete` choice backed by a margin at least `MARGIN`.
    fn softens(&self) -> bool {
        self.choice == "complete" && self.margin.is_some_and(|m| m >= MARGIN)
    }
}

/// Stop rules: mechanical `complete` proceeds regardless of the judge; a
/// mechanical `incomplete` softens to `proceed` iff the judge answers
/// `complete` with a margin at least `MARGIN`, else (low or unknown margin,
/// judge `incomplete`, or fallback) it is `rework`.
pub fn decide(proposal: &str, answer: Option<&Answer>) -> &'static str {
    if proposal == "complete" || answer.is_some_and(|a| a.softens()) {
        "proceed"
    } else {
        "rework"
    }
}

/// Surfaced at presentation: a mechanical `incomplete` softened by the judge,
/// which is asked only on `incomplete`.
pub fn disagreement(answer: Option<&Answer>) -> bool {
    answer.is_some_and(|a| a.softens())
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
    // A mechanical `complete` proceeds whatever the judge answers: skip the call.
    let (answer, answers, input_tokens, error) = if proposal == "complete" {
        (None, Value::Null, None, None)
    } else {
        ctx.judged(
            &questions(&text, &facts, proposal),
            Answer::parse,
            "a valid `completeness` choice",
        )
    };
    let decision = decide(proposal, answer.as_ref());
    let margin = answer.as_ref().map(|a| a.margin).unwrap_or_default();
    let row = json!({
        "issue": issue_field(&issues),
        "proposal": proposal,
        "field_list": field_list(&facts),
        "judge_answer": answer.as_ref().map(|a| a.choice),
        "noul": answer.as_ref().and_then(|a| a.noul),
        "gate_decision": decision,
        "wording_version": WORDING_VERSION,
    });
    let extra = match answer.as_ref() {
        Some(_) => json!({"offending_facts": offending, "margin": margin}),
        None => json!({"offending_facts": offending}),
    };
    Report {
        gate: "plan_completeness",
        stop: decision == "rework",
        decision,
        proposal: json!(proposal),
        answers,
        error,
        disagreement: Some(disagreement(answer.as_ref())),
        input_tokens,
        extra,
    }
    .emit(ctx, row)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISSUE: &str = "#10 gate plan\n\nUse provider zai-coding.";

    fn answer(choice: &'static str, noul: Option<f64>) -> Answer {
        Answer {
            choice,
            noul,
            margin: None,
        }
    }

    fn answered(choice: &'static str, margin: Option<f64>) -> Answer {
        Answer {
            choice,
            noul: None,
            margin,
        }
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
            (
                "incomplete",
                Some(answered("complete", Some(0.7643))),
                "proceed",
            ),
            (
                "incomplete",
                Some(answered("complete", Some(0.09))),
                "rework",
            ),
            ("incomplete", Some(answered("complete", None)), "rework"),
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
        assert!(!disagreement(None));
    }

    #[test]
    fn disagreement_flags_only_an_applied_soften() {
        // Arrange / Act / Assert
        assert!(disagreement(Some(&answered("complete", Some(0.7643)))));
        assert!(!disagreement(Some(&answered("complete", Some(0.09)))));
        assert!(!disagreement(Some(&answered("complete", None))));
        assert!(!disagreement(Some(&answered("incomplete", Some(0.7643)))));
        assert!(!disagreement(None));
    }

    #[test]
    fn parse_reads_choice_and_computes_margin_from_probabilities() {
        // Arrange
        let live = json!({"facts_traceable": {"type": "noul", "noul": 0.8},
            "completeness": {"type": "choice", "choice": "complete",
                "probabilities": {"complete": 0.8815, "incomplete": 0.1172}}});
        let low = json!({"completeness": {"type": "choice", "choice": "complete",
            "probabilities": {"complete": 0.54, "incomplete": 0.45}}});
        let missing = json!({"completeness": {"type": "choice", "choice": "complete"}});
        let partial = json!({"completeness": {"type": "choice", "choice": "complete",
            "probabilities": {"complete": 0.5}}});
        let non_numeric = json!({"completeness": {"type": "choice", "choice": "complete",
            "probabilities": {"complete": "high", "incomplete": 0.1}}});

        // Act
        let parsed_live = Answer::parse(&live);
        let parsed_low = Answer::parse(&low);
        let parsed_missing = Answer::parse(&missing);
        let parsed_partial = Answer::parse(&partial);
        let parsed_non_numeric = Answer::parse(&non_numeric);

        // Assert
        assert_eq!(parsed_live.as_ref().map(|a| a.choice), Some("complete"));
        assert_eq!(parsed_live.as_ref().and_then(|a| a.noul), Some(0.8));
        assert_eq!(parsed_live.as_ref().and_then(|a| a.margin), Some(0.7643));
        let low_margin = parsed_low.as_ref().and_then(|a| a.margin);
        assert!(low_margin.is_some_and(|m| (m - 0.09).abs() < 1e-9));
        assert_eq!(parsed_missing.as_ref().and_then(|a| a.margin), None);
        assert_eq!(parsed_partial.as_ref().and_then(|a| a.margin), None);
        assert_eq!(parsed_non_numeric.as_ref().and_then(|a| a.margin), None);
        assert!(parsed_missing.is_some());
        assert!(parsed_partial.is_some());
        assert!(parsed_non_numeric.is_some());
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
        assert_eq!(
            body["questions"]["facts_traceable"]["criteria"]["true"],
            TRUE_CRITERION
        );
        assert_eq!(
            body["questions"]["facts_traceable"]["criteria"]["false"],
            FALSE_CRITERION
        );
        let choice = &body["questions"]["completeness"];
        assert_eq!(choice["type"], "choice");
        assert_eq!(choice["criteria"]["incomplete"], INCOMPLETE);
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

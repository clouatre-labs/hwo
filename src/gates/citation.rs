// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate citation` (SPEC §5).
//!
//! Wording, polarity, claim support and fallback are ported from the coder
//! skill: `agents-shared/coder-check.md` (Citation gate) and
//! `premise-gate.schema.json` `x-gate-rules.citation_gate`. CHECK's shell
//! check stays the only FAIL producer; the judge confirms or softens it.

use std::fs;
use std::path::{Component, Path};

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Report, ask, tier::issue_field};
use crate::{Code, Outcome, session};

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 1;
/// `x-gate-rules.stop_threshold` ("same polarity"): a mechanical FAIL stands
/// only if `verifiable` noul is at or below it; above, it softens.
const STOP_THRESHOLD: f64 = 0.3;
/// `x-gate-rules.disagreement_threshold`: noul at or below it on a mechanical
/// pass, or on `supported`, is a disagreement surfaced at presentation.
const DISAGREEMENT_THRESHOLD: f64 = 0.3;
/// Lines around the anchor, as in CHECK's +/-2 line symbol match.
const CONTEXT: usize = 2;
/// Longest excerpt sent per anchor.
const MAX_LINES: usize = 60;

/// `x-gate-rules.citation_gate.question`, verbatim.
const VERIFIABLE: &str =
    "Is each path:line citation verifiable at that exact anchor in the worktree?";
/// `x-gate-rules.citation_gate.claim_support`, verbatim.
const SUPPORTED: &str = "does each citation's content support its claim? Provider/model/env-var claims (SDK string literals, URLs/endpoints, process.env.* keys) are first-class; grounding sources: issue text, authoritative vendor source, or accepted artifact recorded in a handoff -- junk or third-party-only results do not ground";

#[derive(clap::Args)]
pub struct Args {
    /// JSON file {"claims": [{"anchor": "path:line[-end]", "claim": "...", "verified": bool}]}
    #[arg(long)]
    claims: String,
    /// Session id; inferred when the cwd is inside .worktrees/<id>
    #[arg(long)]
    session: Option<u64>,
}

/// One citation and CHECK's mechanical verdict on it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    /// `path:line` or `path:start-end`, relative to the worktree.
    anchor: String,
    /// What the citation is cited for.
    claim: String,
    /// CHECK's shell check: file exists, content in range, symbol word-boundary match +/-2 lines.
    verified: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claims {
    claims: Vec<Claim>,
}

/// `noul` of answer `key`; `None` when absent or not a number.
fn noul(answers: &Value, key: &str) -> Option<f64> {
    answers[key]["noul"].as_f64()
}

/// Numbered lines `start-2..=end+2` of a relative anchor inside `root`;
/// `None` when the anchor does not parse, escapes `root` or cannot be read.
fn excerpt(root: &Path, anchor: &str) -> Option<String> {
    let (path, range) = anchor.rsplit_once(':')?;
    let (start, end) = match range.split_once('-') {
        Some((a, b)) => (a.parse::<usize>().ok()?, b.parse::<usize>().ok()?),
        None => (range.parse().ok()?, range.parse().ok()?),
    };
    let path = Path::new(path);
    if start == 0 || end < start || !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let first = start.saturating_sub(CONTEXT).max(1);
    let last = (end + CONTEXT).min(first + MAX_LINES - 1);
    let text = fs::read_to_string(root.join(path)).ok()?;
    let lines: Vec<String> = text
        .lines()
        .enumerate()
        .map(|(i, line)| (i + 1, line))
        .filter(|(n, _)| (first..=last).contains(n))
        .map(|(n, line)| format!("{n}: {line}"))
        .collect();
    Some(lines.join("\n"))
}

/// The batched request: per anchor, one `verifiable_<i>` and one `supported_<i>` noul.
pub fn questions(claims: &[Claim], excerpts: &[Option<String>]) -> Value {
    let state: Vec<Value> = claims
        .iter()
        .zip(excerpts)
        .map(|(c, content)| {
            json!({
                "anchor": c.anchor,
                "claim": c.claim,
                "mechanical": if c.verified { "pass" } else { "fail" },
                "content": content,
            })
        })
        .collect();
    let mut questions = serde_json::Map::new();
    for (i, c) in claims.iter().enumerate() {
        let anchor = format!(" Anchor {i}: `{}`.", c.anchor);
        questions.insert(
            format!("verifiable_{i}"),
            json!({"type": "noul", "instructions": format!("{VERIFIABLE}{anchor}")}),
        );
        questions.insert(
            format!("supported_{i}"),
            json!({"type": "noul", "instructions": format!("{SUPPORTED}{anchor}")}),
        );
    }
    json!({ "state": { "citations": state }, "questions": questions })
}

/// `fail` when any mechanical FAIL is unverified by the judge (`verifiable`
/// noul at or below the stop threshold, or no answers); else `pass_with_notes`
/// when anchors disagree, else `pass`. The judge never creates a FAIL.
pub fn decide(claims: &[Claim], answers: Option<&Value>) -> (&'static str, Vec<Value>) {
    let mut failed = false;
    let mut disagreements = Vec::new();
    for (i, c) in claims.iter().enumerate() {
        let mechanical = if c.verified { "pass" } else { "fail" };
        let verifiable = answers.and_then(|a| noul(a, &format!("verifiable_{i}")));
        let supported = answers.and_then(|a| noul(a, &format!("supported_{i}")));
        let mut flag = |question: &str, noul: f64| {
            disagreements.push(json!({
                "anchor": c.anchor, "mechanical": mechanical, "question": question, "noul": noul,
            }));
        };
        match (c.verified, verifiable) {
            (false, Some(n)) if n > STOP_THRESHOLD => flag("verifiable", n),
            (false, _) => failed = true,
            (true, Some(n)) if n <= DISAGREEMENT_THRESHOLD => flag("verifiable", n),
            _ => {}
        }
        if let Some(n) = supported.filter(|n| *n <= DISAGREEMENT_THRESHOLD) {
            flag("supported", n);
        }
    }
    let verdict = match (failed, disagreements.is_empty()) {
        (true, _) => "fail",
        (false, false) => "pass_with_notes",
        (false, true) => "pass",
    };
    (verdict, disagreements)
}

/// Reads and parses `--claims`; a missing or malformed file exits 2.
fn load(path: &str) -> Result<Vec<Claim>, Outcome> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"));
    text.and_then(|t| {
        serde_json::from_str::<Claims>(&t).map_err(|e| format!("invalid claims file {path}: {e}"))
    })
    .map(|c| c.claims)
    .map_err(|error| Outcome::Fail {
        code: Code::Invalid,
        error,
        hint: r#"write {"claims": [{"anchor": "src/x.rs:12", "claim": "...", "verified": true}]}, then rerun"#.to_string(),
    })
}

/// Runs `hwo gate citation`: one Clef call over every anchor, else fallback
/// (the mechanical verdict stands); no call when there are no claims.
pub fn run(args: &Args) -> Outcome {
    let (_, session) = match session::resolve(args.session) {
        Ok(found) => found,
        Err(outcome) => return outcome,
    };
    let claims = match load(&args.claims) {
        Ok(claims) => claims,
        Err(outcome) => return outcome,
    };
    let (answers, error) = if claims.is_empty() {
        (Value::Null, None)
    } else {
        let excerpts: Vec<_> = claims
            .iter()
            .map(|c| excerpt(&session.worktree, &c.anchor))
            .collect();
        let required = |answers: &Value| {
            (0..claims.len()).all(|i| noul(answers, &format!("verifiable_{i}")).is_some())
        };
        match ask(&questions(&claims, &excerpts)).and_then(|answers| {
            required(&answers)
                .then_some(answers)
                .ok_or_else(|| "answer lacks a `verifiable_<i>` noul per anchor".to_string())
        }) {
            Ok(answers) => (answers, None),
            Err(error) => (Value::Null, Some(error)),
        }
    };
    let judged = (!answers.is_null()).then_some(&answers);
    let proposal = if claims.iter().all(|c| c.verified) {
        "pass"
    } else {
        "fail"
    };
    let (verdict, disagreements) = decide(&claims, judged);
    let row = json!({
        "issue": issue_field(&session.issues()),
        "verdict": verdict,
        "gate_decision": verdict,
        "disagreements": disagreements,
        "wording_version": WORDING_VERSION,
    });
    Report {
        gate: "citation",
        code: if verdict == "fail" {
            Code::Decision
        } else {
            Code::Ok
        },
        decision: verdict,
        proposal: json!(proposal),
        answers,
        error,
        disagreement: !disagreements.is_empty(),
        extra: json!({ "verdict": verdict, "disagreements": disagreements }),
    }
    .emit(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(anchor: &str, verified: bool) -> Claim {
        Claim {
            anchor: anchor.to_string(),
            claim: "c".to_string(),
            verified,
        }
    }

    #[test]
    fn mechanical_pass_with_agreeing_judge_passes() {
        // Arrange
        let claims = [claim("a.rs:1", true)];
        let answers = json!({"verifiable_0": {"noul": 0.9}, "supported_0": {"noul": 0.8}});

        // Act
        let (verdict, disagreements) = decide(&claims, Some(&answers));

        // Assert
        assert_eq!(verdict, "pass");
        assert!(disagreements.is_empty());
    }

    #[test]
    fn judge_never_creates_a_fail_and_dissent_is_listed() {
        // Arrange
        let claims = [claim("a.rs:1", true)];
        let answers = json!({"verifiable_0": {"noul": 0.1}, "supported_0": {"noul": 0.3}});

        // Act
        let (verdict, disagreements) = decide(&claims, Some(&answers));

        // Assert
        assert_eq!(verdict, "pass_with_notes");
        assert_eq!(disagreements.len(), 2);
        assert_eq!(disagreements[0]["question"], "verifiable");
        assert_eq!(disagreements[1]["question"], "supported");
    }

    #[test]
    fn judge_softens_a_mechanical_fail_above_the_threshold() {
        // Arrange
        let claims = [claim("a.rs:1", false)];
        let answers = json!({"verifiable_0": {"noul": 0.31}});

        // Act
        let (verdict, disagreements) = decide(&claims, Some(&answers));

        // Assert
        assert_eq!(verdict, "pass_with_notes");
        assert_eq!(disagreements[0]["mechanical"], "fail");
    }

    #[test]
    fn mechanical_fail_stands_at_the_threshold() {
        // Arrange
        let claims = [claim("a.rs:1", false), claim("b.rs:2", true)];
        let answers = json!({"verifiable_0": {"noul": 0.3}, "verifiable_1": {"noul": 0.9}});

        // Act
        let (verdict, disagreements) = decide(&claims, Some(&answers));

        // Assert
        assert_eq!(verdict, "fail");
        assert!(disagreements.is_empty());
    }

    #[test]
    fn fallback_keeps_the_mechanical_verdict() {
        // Arrange
        let failing = [claim("a.rs:1", true), claim("b.rs:2", false)];
        let passing = [claim("a.rs:1", true)];

        // Act / Assert
        assert_eq!(decide(&failing, None), ("fail", vec![]));
        assert_eq!(decide(&passing, None), ("pass", vec![]));
        assert_eq!(decide(&[], None), ("pass", vec![]));
    }

    #[test]
    fn questions_batch_both_nouls_per_anchor() {
        // Arrange
        let claims = [claim("a.rs:1", false), claim("b.rs:2", true)];

        // Act
        let body = questions(&claims, &[Some("1: x".to_string()), None]);

        // Assert
        assert_eq!(body["questions"].as_object().unwrap().len(), 4);
        let q = body["questions"]["verifiable_1"]["instructions"]
            .as_str()
            .unwrap();
        assert!(q.starts_with(VERIFIABLE) && q.ends_with("Anchor 1: `b.rs:2`."));
        assert_eq!(body["state"]["citations"][0]["mechanical"], "fail");
        assert_eq!(body["state"]["citations"][1]["content"], Value::Null);
    }

    #[test]
    fn excerpt_numbers_lines_around_the_anchor() {
        // Arrange
        let dir = tempfile::TempDir::new().unwrap();
        let text: String = (1..=10).map(|n| format!("l{n}\n")).collect();
        fs::write(dir.path().join("f.rs"), text).unwrap();

        // Act / Assert
        assert_eq!(
            excerpt(dir.path(), "f.rs:1").unwrap(),
            "1: l1\n2: l2\n3: l3"
        );
        assert_eq!(excerpt(dir.path(), "f.rs:5-6").unwrap().lines().count(), 6);
    }

    #[test]
    fn excerpt_rejects_bad_or_escaping_anchors() {
        // Arrange
        let dir = tempfile::TempDir::new().unwrap();

        // Act / Assert
        for anchor in [
            "f.rs",
            "f.rs:0",
            "f.rs:3-1",
            "../f.rs:1",
            "/etc/hosts:1",
            "f.rs:1",
        ] {
            assert_eq!(excerpt(dir.path(), anchor), None, "{anchor}");
        }
    }
}

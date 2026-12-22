// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate check` (SPEC §5).
//!
//! Post-`BUILD` gate deciding whether to run `coder-check` or `fast_ship`:
//! deterministic `check_floor` checks first, otherwise a 4-level Clef `score`
//! question (`score >= 1.5 || upper_tail >= 0.35`, fail-safe to `run_check` on fallback).

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::guard::ScoreAnswer;
use super::{Ctx, Report, issue_field};
use crate::handoff::Stage;
use crate::{Code, Outcome};

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 1;
/// Expected-score threshold (0-indexed across 4 levels: 0..=3).
const SCORE_THRESHOLD: f64 = 1.5;
/// Upper-tail probability mass threshold (`P(level >= 2)`).
const UPPER_TAIL_THRESHOLD: f64 = 0.35;

const SCORE_CRITERIA: &[&str] = &[
    "0: clean minimal diff with passing tests and no compliance risk",
    "1: routine low-risk change where furet and unit tests suffice",
    "2: non-trivial diff or edge cases warranting full CHECK verification",
    "3: high defect, regression, or compliance risk requiring full CHECK",
];

#[derive(clap::Args)]
pub struct Args {
    /// Path to `furet review --output json` report
    #[arg(long)]
    furet: Option<PathBuf>,
    /// Changed line count in the diff
    #[arg(long)]
    lines: Option<u64>,
    /// Issue whose snapshot issue-<N>.json is sent (repeatable); default: every snapshot
    #[arg(long = "issue")]
    issues: Vec<u64>,
}

fn is_report_or_citation_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".typ") || lower.ends_with(".tex") {
        return true;
    }
    Path::new(&lower)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            name.starts_with("methodology")
                || name.starts_with("report")
                || name.starts_with("paper")
        })
}

fn furet_flagged(furet: &Value) -> bool {
    let verdict = furet["verdict"]
        .as_str()
        .or_else(|| furet["review"]["verdict"].as_str());
    let bad_verdict = matches!(
        verdict,
        Some("request_changes" | "needs_human" | "REQUEST_CHANGES" | "NEEDS_HUMAN")
    );
    let has_findings = furet["findings"]
        .as_array()
        .is_some_and(|items| !items.is_empty());
    bad_verdict || has_findings
}

/// Deterministic floor forcing `coder-check` before shipping.
pub fn check_floor(
    plan: &Value,
    build: &Value,
    guard: Option<&Value>,
    furet: Option<&Value>,
    lines: Option<u64>,
) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    if guard.is_some() {
        reasons.push("guard_constraints");
    }
    if build["test_results"]["failed"].as_u64().unwrap_or(0) > 0 {
        reasons.push("test_failures");
    }
    if furet.is_some_and(furet_flagged) {
        reasons.push("furet_findings");
    }
    let has_external_facts = plan["external_facts"]
        .as_array()
        .is_some_and(|facts| !facts.is_empty());
    let has_report_file = build["files_changed"].as_array().is_some_and(|files| {
        files
            .iter()
            .filter_map(Value::as_str)
            .any(is_report_or_citation_file)
    });
    if has_external_facts || has_report_file {
        reasons.push("external_facts_or_report");
    }
    let over_budget = lines.is_some_and(|n| {
        plan["line_budget"]["total_max"]
            .as_u64()
            .is_some_and(|max| max > 0 && n > max)
    });
    if over_budget {
        reasons.push("line_budget_exceeded");
    }
    reasons
}

/// Build the `{state, questions}` payload for `check_risk`.
pub fn questions(plan: &Value, build: &Value, furet: Option<&Value>) -> Value {
    json!({
        "state": {
            "overview": plan["overview"],
            "files_changed": build["files_changed"],
            "test_results": build["test_results"],
            "summary": build["summary"],
            "furet_review": furet.cloned().unwrap_or(Value::Null),
        },
        "questions": {
            "check_risk": {
                "type": "score",
                "instructions": "Rate the risk of fast-shipping this BUILD without running the full `coder-check` validation agent.",
                "criteria": SCORE_CRITERIA,
            }
        }
    })
}

/// Decide whether `CHECK` runs from a `ScoreAnswer`.
pub fn decide(answer: &ScoreAnswer) -> (bool, &'static str) {
    if answer.score >= SCORE_THRESHOLD
        || answer.upper_tail.is_some_and(|t| t >= UPPER_TAIL_THRESHOLD)
    {
        (true, "run_check")
    } else {
        (false, "fast_ship")
    }
}

fn read_furet(path: &Path) -> Result<Value, Outcome> {
    let text = fs::read_to_string(path).map_err(|e| {
        Outcome::fail(
            Code::Invalid,
            format!("cannot read furet report {}: {e}", path.display()),
            "run `furet review --output json > furet-review.json` and pass --furet <path>",
        )
    })?;
    serde_json::from_str(&text).map_err(|e| {
        Outcome::fail(
            Code::Invalid,
            format!("invalid furet JSON in {}: {e}", path.display()),
            "pass valid JSON produced by `furet review --output json`",
        )
    })
}

/// Runs `hwo gate check`: deterministic `check_floor` first, else one Clef `score` call
/// (failing safe to `run_check`).
pub fn run(ctx: &Ctx, args: &Args) -> Result<Outcome, Outcome> {
    let plan = ctx.require(Stage::Plan)?;
    let build = ctx.require(Stage::Build)?;
    let guard = ctx.handoff(Stage::Guard)?;
    let furet = args.furet.as_deref().map(read_furet).transpose()?;
    let issues = ctx.issues(&args.issues);
    let floor_reasons = check_floor(&plan, &build, guard.as_ref(), furet.as_ref(), args.lines);

    let (run_check, decision, answer, answers, error) = if !floor_reasons.is_empty() {
        (true, "run_check", None, Value::Null, None)
    } else {
        let (parsed, answers, error) = ctx.judged(
            &questions(&plan, &build, furet.as_ref()),
            |a| ScoreAnswer::parse(a, "check_risk"),
            "a valid `check_risk` score in [0, 3]",
        );
        let (run_check, decision) = match &parsed {
            Some(ans) => decide(ans),
            None => (true, "run_check"),
        };
        (run_check, decision, parsed, answers, error)
    };

    let score = answer.as_ref().map(|a| a.score);
    let upper_tail = answer.as_ref().and_then(|a| a.upper_tail);
    let row = json!({
        "issue": issue_field(&issues),
        "run_check": run_check,
        "score": score,
        "upper_tail": upper_tail,
        "floor_reasons": floor_reasons,
        "gate_decision": decision,
        "wording_version": WORDING_VERSION,
    });
    Report {
        gate: "check",
        stop: false,
        decision,
        proposal: json!("build"),
        answers,
        error,
        disagreement: false,
        extra: json!({
            "run_check": run_check,
            "score": score,
            "upper_tail": upper_tail,
            "floor_reasons": floor_reasons,
        }),
    }
    .emit(ctx, row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_plan() -> Value {
        json!({
            "overview": "Update helper",
            "external_facts": [],
            "line_budget": {"total_max": 100}
        })
    }

    fn base_build() -> Value {
        json!({
            "summary": "Updated helper",
            "files_changed": ["src/util.rs"],
            "test_results": {"passed": 3, "failed": 0, "skipped": 0}
        })
    }

    #[test]
    fn clean_build_has_empty_check_floor() {
        // Arrange
        let (plan, build) = (base_plan(), base_build());
        let furet = json!({"verdict": "approve", "findings": []});

        // Act / Assert
        assert!(check_floor(&plan, &build, None, Some(&furet), Some(40)).is_empty());
    }

    #[test]
    fn check_floor_triggers_on_all_five_conditions() {
        // Arrange
        let mut plan = base_plan();
        plan["external_facts"] =
            json!([{"kind": "api_surface", "value": "x", "source": "grounded"}]);
        let mut build = base_build();
        build["test_results"]["failed"] = json!(1);
        build["files_changed"] = json!(["docs/REPORT.md"]);
        let guard = json!({"recommendation": "A"});
        let furet = json!({"verdict": "request_changes", "findings": [{"rule_id": "x"}]});

        // Act
        let reasons = check_floor(&plan, &build, Some(&guard), Some(&furet), Some(101));

        // Assert
        assert_eq!(
            reasons,
            vec![
                "guard_constraints",
                "test_failures",
                "furet_findings",
                "external_facts_or_report",
                "line_budget_exceeded",
            ]
        );
    }

    #[test]
    fn decide_triggers_on_score_or_upper_tail_thresholds() {
        // Arrange
        let low = ScoreAnswer {
            score: 1.49,
            upper_tail: Some(0.34),
            probabilities: None,
        };
        let score_hit = ScoreAnswer {
            score: 1.5,
            upper_tail: Some(0.1),
            probabilities: None,
        };
        let tail_hit = ScoreAnswer {
            score: 1.1,
            upper_tail: Some(0.35),
            probabilities: None,
        };

        // Act / Assert
        assert_eq!(decide(&low), (false, "fast_ship"));
        assert_eq!(decide(&score_hit), (true, "run_check"));
        assert_eq!(decide(&tail_hit), (true, "run_check"));
    }

    #[test]
    fn missing_furet_file_returns_invalid_outcome() {
        // Arrange
        let missing = Path::new("/nonexistent/furet-review.json");

        // Act
        let err = read_furet(missing).unwrap_err();

        // Assert
        assert_eq!(err.render().code, Code::Invalid as u8);
    }
}

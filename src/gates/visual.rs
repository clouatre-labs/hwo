// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate visual` (SPEC §5).
//!
//! One Clef request per screenshot.

use serde_json::{Map, Value, json};

use super::{Ctx, Report, issue_field, parsed};
use crate::clef::{self, CallError};
use crate::handoff::Stage;
use crate::{Code, Outcome, log};

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 2;
/// `noul` at or above this flags a layout defect.
const DEFECT_THRESHOLD: f64 = 0.5;
/// `criteria` for the per-page `defect` noul.
const TRUE_CRITERION: &str =
    "the defect named in the per-page instructions is visible on this page";
/// `criteria` for the per-page `defect` noul.
const FALSE_CRITERION: &str = "that defect is not visible on this page";

/// The `noul` question for one page.
fn wording(page: &str) -> String {
    format!(
        "Does the rendering in `{page}` show a layout defect: misalignment, overlap, missing styles, or broken rendering?"
    )
}

/// Screenshot file stem of a page or route: `/settings/profile` is
/// `settings-profile`, `/` is `index`; `shot-<slug>.png` in the session dir.
pub fn slug(page: &str) -> String {
    let slug = page.trim_matches('/').replace('/', "-");
    if slug.is_empty() {
        "index".to_string()
    } else {
        slug
    }
}

/// The request for one page's screenshot, sent as the only image.
pub fn questions(page: &str) -> Value {
    json!({
        "state": { "page": page },
        "questions": {
            "defect": {
                "type": "noul",
                "instructions": wording(page),
                "criteria": { "true": TRUE_CRITERION, "false": FALSE_CRITERION },
            }
        }
    })
}

/// A page and its `defect` noul, or why it has none.
type PageResult = (String, Result<f64, String>);

/// The gate outcome over every page.
#[derive(Debug, PartialEq)]
pub struct Verdict {
    /// `pass`, `defect` or `recheck`.
    pub decision: &'static str,
    /// Log value: `proceed`, `respawn` or `recheck` (fallback).
    pub gate_decision: &'static str,
    /// Pages with `noul >= 0.5`.
    pub flagged: Vec<String>,
    pub noul_max: Option<f64>,
}

/// Any `noul >= 0.5` is a defect; else any page without an answer rechecks;
/// else all below pass.
pub fn decide(results: &[PageResult]) -> Verdict {
    let flagged: Vec<String> = results
        .iter()
        .filter(|(_, r)| r.as_ref().is_ok_and(|n| *n >= DEFECT_THRESHOLD))
        .map(|(page, _)| page.clone())
        .collect();
    let noul_max = results
        .iter()
        .filter_map(|(_, r)| r.as_ref().ok().copied())
        .reduce(f64::max);
    let (decision, gate_decision) = if !flagged.is_empty() {
        ("defect", "respawn")
    } else if results.iter().any(|(_, r)| r.is_err()) {
        ("recheck", "recheck")
    } else {
        ("pass", "proceed")
    };
    Verdict {
        decision,
        gate_decision,
        flagged,
        noul_max,
    }
}

/// The `defect` noul, present and in range.
fn parse(answers: &Value) -> Option<f64> {
    answers["defect"]["noul"]
        .as_f64()
        .filter(|n| (0.0..=1.0).contains(n))
}

/// The judged pages: each page's `defect` noul or error, the answers of the
/// judged pages and the summed per-page usage `input_tokens`.
type JudgedPages = (Vec<PageResult>, Map<String, Value>, Option<u64>);

/// Sum per-page `input_tokens`: `Some(sum)` when at least one page reported usage,
/// `None` when none did (or the call was skipped or fell back).
fn sum_usage(sum: Option<u64>, tokens: Option<u64>) -> Option<u64> {
    match (sum, tokens) {
        (_, None) => sum,
        (None, Some(t)) => Some(t),
        (Some(s), Some(t)) => Some(s + t),
    }
}

/// One Clef call per page screenshot, after loading every image so a bad file spends no
/// request: each page's `defect` noul or error, and the answers of the judged pages.
/// A request the API rejects exits 2, because a new screenshot or model fixes it.
fn judge(ctx: &Ctx, pages: &[String]) -> Result<JudgedPages, Outcome> {
    let shots: Vec<_> = (pages.iter())
        .map(|p| ctx.session.dir.join(format!("shot-{}.png", slug(p))))
        .collect();
    if let Some(shot) = shots.iter().find(|s| !s.is_file()) {
        let error = format!("missing screenshot {}", shot.display());
        let hint = "re-spawn BUILD to screenshot each plan.visual[] page as shot-<slug>.png in the session dir (route /a/b is shot-a-b.png, / is shot-index.png)";
        return Err(Outcome::fail(Code::Invalid, error, hint));
    }
    let images = (shots.iter())
        .map(|shot| clef::load_images(std::slice::from_ref(shot)))
        .collect::<Result<Vec<_>, _>>()?;
    let mut answers = Map::new();
    let mut usage: Option<u64> = None;
    let mut results = Vec::with_capacity(pages.len());
    for (page, image) in pages.iter().zip(images) {
        let mut body = questions(page);
        body["images"] = json!(image);
        let result = ctx.clef.call(&body, None);
        if let Err(CallError {
            rejected: true,
            text,
        }) = &result
        {
            // Best effort, as in `judge`; the row names no page (SPEC §4).
            let session = ctx.session.id.to_string();
            let row = json!({ "stage": "visual", "session": session, "rejected": text, "fallback": false });
            let _ = log::append(row, Some(&ctx.repo));
            let hint = "recapture the page as a smaller valid PNG and rerun; on \"No route for that URI\" fix --model or HWO_MODEL instead";
            return Err(Outcome::fail(
                Code::Invalid,
                format!("{page}: {text}"),
                hint,
            ));
        }
        let (noul, answer, input_tokens, error) = parsed(result, parse, "a valid `defect` noul");
        if noul.is_some() {
            answers.insert(page.clone(), answer);
        }
        results.push((page.clone(), noul.ok_or_else(|| error.unwrap_or_default())));
        usage = sum_usage(usage, input_tokens);
    }
    Ok((results, answers, usage))
}

/// Runs `hwo gate visual`: one Clef call per `shot-<slug>.png`; no call and
/// no log row when `plan.visual[]` is empty or absent.
pub fn run(ctx: &Ctx) -> Result<Outcome, Outcome> {
    let plan = ctx.require(Stage::Plan)?;
    let pages: Vec<String> = serde_json::from_value(plan["visual"].clone()).unwrap_or_default();
    let (results, answers, input_tokens) = judge(ctx, &pages)?;
    let verdict = decide(&results);
    let defect = verdict.decision == "defect";
    let errors: Vec<String> = (results.iter())
        .filter_map(|(page, r)| r.as_ref().err().map(|e| format!("{page}: {e}")))
        .collect();
    let report = Report {
        gate: "visual",
        stop: verdict.decision != "pass",
        decision: verdict.decision,
        proposal: json!(pages),
        answers: if answers.is_empty() {
            Value::Null
        } else {
            Value::Object(answers)
        },
        error: (!errors.is_empty()).then(|| errors.join("; ")),
        disagreement: Some(defect),
        input_tokens,
        extra: json!({ "flagged": verdict.flagged, "noul_max": verdict.noul_max }),
    };
    if pages.is_empty() {
        let (code, out) = report.output();
        return Ok(Outcome::Report(code, out));
    }
    let mut row = json!({
        "issue": issue_field(&ctx.session.issues()),
        "verdict": if defect { "fail" } else { verdict.decision },
        "noul_max": verdict.noul_max,
        "gate_decision": verdict.gate_decision,
        "pages": pages.len(),
        "flagged": verdict.flagged.len(),
        "wording_version": WORDING_VERSION,
    });
    let reasons: Vec<&str> = (results.iter())
        .filter_map(|(_, r)| r.as_ref().err().map(String::as_str))
        .collect();
    if !reasons.is_empty() {
        row["error"] = json!(reasons.join("; "));
    }
    report.emit(ctx, row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(page: &str, noul: f64) -> (String, Result<f64, String>) {
        (page.to_string(), Ok(noul))
    }

    fn err(page: &str) -> (String, Result<f64, String>) {
        (page.to_string(), Err("timeout".to_string()))
    }

    #[test]
    fn sum_usage_totals_per_page_tokens() {
        // Arrange / Act / Assert: pages are summed, never last-call-wins
        assert_eq!(sum_usage(None, None), None);
        assert_eq!(sum_usage(None, Some(10)), Some(10));
        assert_eq!(sum_usage(Some(10), None), Some(10));
        assert_eq!(sum_usage(Some(10), Some(7)), Some(17));
        assert_eq!(sum_usage(sum_usage(Some(10), Some(7)), Some(3)), Some(20));
    }

    #[test]
    fn all_below_threshold_pass() {
        // Arrange
        let results = [ok("home", 0.1), ok("settings", 0.49)];

        // Act
        let verdict = decide(&results);

        // Assert
        assert_eq!(verdict.decision, "pass");
        assert_eq!(verdict.gate_decision, "proceed");
        assert!(verdict.flagged.is_empty());
        assert_eq!(verdict.noul_max, Some(0.49));
    }

    #[test]
    fn threshold_is_inclusive_and_names_the_pages() {
        // Arrange
        let results = [ok("home", 0.5), ok("about", 0.2), ok("settings", 0.9)];

        // Act
        let verdict = decide(&results);

        // Assert
        assert_eq!(verdict.decision, "defect");
        assert_eq!(verdict.gate_decision, "respawn");
        assert_eq!(verdict.flagged, ["home", "settings"]);
        assert_eq!(verdict.noul_max, Some(0.9));
    }

    #[test]
    fn a_page_without_an_answer_rechecks() {
        // Arrange
        let all_failed = [err("home"), err("settings")];
        let one_failed = [ok("home", 0.2), err("settings")];

        // Act
        let none = decide(&all_failed);
        let partial = decide(&one_failed);

        // Assert
        assert_eq!((none.decision, none.gate_decision), ("recheck", "recheck"));
        assert_eq!(none.noul_max, None);
        assert_eq!(
            (partial.decision, partial.gate_decision),
            ("recheck", "recheck")
        );
    }

    #[test]
    fn a_real_defect_wins_over_a_fallback() {
        // Arrange
        let results = [err("home"), ok("settings", 0.7)];

        // Act
        let verdict = decide(&results);

        // Assert
        assert_eq!(verdict.decision, "defect");
        assert_eq!(verdict.flagged, ["settings"]);
    }

    #[test]
    fn routes_map_to_flat_screenshot_names() {
        // Arrange
        let cases = [
            ("home", "home"),
            ("/settings", "settings"),
            ("/settings/profile/", "settings-profile"),
            ("/", "index"),
        ];

        // Act / Assert
        for (page, expected) in cases {
            assert_eq!(slug(page), expected, "{page}");
        }
    }

    #[test]
    fn questions_follow_the_skill_wording() {
        // Arrange / Act
        let body = questions("home");

        // Assert
        let q = &body["questions"]["defect"];
        assert_eq!(q["type"], "noul");
        assert_eq!(
            q["instructions"],
            "Does the rendering in `home` show a layout defect: misalignment, overlap, missing styles, or broken rendering?"
        );
        assert_eq!(q["criteria"]["true"], TRUE_CRITERION);
        assert_eq!(q["criteria"]["false"], FALSE_CRITERION);
    }
}

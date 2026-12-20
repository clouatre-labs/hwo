// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo gate visual` (SPEC §5).
//!
//! Wording, threshold and fallback are ported from the coder skill:
//! `references/gates.md` (Visual gate). One Clef request per screenshot.

use std::fs;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::tier::issue_field;
use super::{MODEL, Report, ask};
use crate::{Code, Outcome, clef, session};

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 1;
/// `noul` at or above this flags a layout defect.
const DEFECT_THRESHOLD: f64 = 0.5;

#[derive(clap::Args)]
pub struct Args {
    /// Session id; inferred when the cwd is inside .worktrees/<id>
    #[arg(long)]
    session: Option<u64>,
}

/// The `gates.md` noul question for one page, verbatim.
fn wording(page: &str) -> String {
    format!(
        "Does the rendering in `{page}` show a layout defect: misalignment, overlap, missing styles, or broken rendering?"
    )
}

/// The request for one page's screenshot, sent as the only image.
pub fn questions(page: &str) -> Value {
    json!({
        "state": { "page": page },
        "questions": { "defect": { "type": "noul", "instructions": wording(page) } }
    })
}

/// The gate outcome over every page.
#[derive(Debug, PartialEq)]
pub struct Verdict {
    /// `pass` or `defect`.
    pub decision: &'static str,
    /// Log value: `proceed`, `respawn` or `skip` (fallback).
    pub gate_decision: &'static str,
    /// Pages with `noul >= 0.5`.
    pub flagged: Vec<String>,
    pub noul_max: Option<f64>,
}

/// Any `noul >= 0.5` is a defect; else any failed page is a fallback that
/// proceeds (never blocks); else all below pass.
pub fn decide(results: &[(String, Result<f64, String>)]) -> Verdict {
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
        ("pass", "skip")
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

/// `plan.visual[]`; a missing plan exits 2, an absent key is no pages.
fn pages(dir: &Path) -> Result<Vec<String>, Outcome> {
    let path = dir.join("02-plan.json");
    let plan: Value = fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| Outcome::Fail {
            code: Code::Invalid,
            error: format!("missing or invalid plan {}", path.display()),
            hint: "re-spawn the planner, then run `hwo handoff check plan`".to_string(),
        })?;
    Ok(plan["visual"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect())
}

/// One Clef request for one page: its `noul`, or the fallback reason.
fn judge(page: &str, image: String) -> Result<(f64, Value), String> {
    let mut body = questions(page);
    body["images"] = json!([image]);
    let answers = ask(&body)?;
    let noul = answers["defect"]["noul"]
        .as_f64()
        .ok_or("answer has no `defect` noul")?;
    Ok((noul, answers))
}

/// Runs `hwo gate visual`: one Clef call per `shot-<page>.png`.
pub fn run(args: &Args) -> Outcome {
    let (_, session) = match session::resolve(args.session) {
        Ok(found) => found,
        Err(outcome) => return outcome,
    };
    let pages = match pages(&session.dir) {
        Ok(pages) => pages,
        Err(outcome) => return outcome,
    };
    let shots: Vec<_> = pages
        .iter()
        .map(|p| session.dir.join(format!("shot-{p}.png")))
        .collect();
    if let Some(shot) = shots.iter().find(|s| !s.is_file()) {
        return Outcome::Fail {
            code: Code::Invalid,
            error: format!("missing screenshot {}", shot.display()),
            hint: "re-spawn BUILD to screenshot each plan.visual[] page as shot-<name>.png in the session dir".to_string(),
        };
    }
    // Byte limits of the model `ask` will use, resolved once by `gates::run`.
    let model = MODEL.get().copied().unwrap_or(clef::DEFAULT_MODEL);
    let mut images = Vec::with_capacity(shots.len());
    for shot in &shots {
        match clef::load_images(std::slice::from_ref(shot), model) {
            Ok(mut one) => images.push(one.remove(0)),
            Err(outcome) => return outcome,
        }
    }
    let mut answers = Map::new();
    let results: Vec<(String, Result<f64, String>)> = pages
        .iter()
        .zip(images)
        .map(|(page, image)| {
            let result = judge(page, image).map(|(noul, a)| {
                answers.insert(page.clone(), a);
                noul
            });
            (page.clone(), result)
        })
        .collect();
    let verdict = decide(&results);
    let errors: Vec<String> = results
        .iter()
        .filter_map(|(page, r)| r.as_ref().err().map(|e| format!("{page}: {e}")))
        .collect();
    let row = json!({
        "issue": issue_field(&session.issues()),
        "verdict": if verdict.decision == "defect" { "fail" } else { "pass" },
        "noul_max": verdict.noul_max,
        "gate_decision": verdict.gate_decision,
        "pages": pages,
        "flagged": verdict.flagged,
        "wording_version": WORDING_VERSION,
    });
    let defect = verdict.decision == "defect";
    Report {
        gate: "visual",
        code: if defect { Code::Decision } else { Code::Ok },
        decision: verdict.decision,
        proposal: json!(pages),
        answers: if answers.is_empty() {
            Value::Null
        } else {
            Value::Object(answers)
        },
        error: (!errors.is_empty()).then(|| errors.join("; ")),
        disagreement: defect,
        extra: json!({ "flagged": verdict.flagged, "noul_max": verdict.noul_max }),
    }
    .emit(row)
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
    fn fallback_proceeds_without_blocking() {
        // Arrange
        let all_failed = [err("home"), err("settings")];
        let one_failed = [ok("home", 0.2), err("settings")];

        // Act
        let none = decide(&all_failed);
        let partial = decide(&one_failed);

        // Assert
        assert_eq!((none.decision, none.gate_decision), ("pass", "skip"));
        assert_eq!(none.noul_max, None);
        assert_eq!((partial.decision, partial.gate_decision), ("pass", "skip"));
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
        assert!(q.get("criteria").is_none());
    }
}

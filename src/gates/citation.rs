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
use serde_json::{Map, Value, json};

use super::{Ctx, Report, issue_field};
use crate::{Code, Outcome, clef};

/// Version of the question wording below; bump on any text change.
pub const WORDING_VERSION: u32 = 1;
/// `x-gate-rules.stop_threshold` ("same polarity"): a mechanical FAIL softens
/// only when both `verifiable` and `supported` nouls are above it.
const STOP_THRESHOLD: f64 = 0.3;
/// `x-gate-rules.disagreement_threshold`: noul at or below it on a mechanical
/// pass, or on `supported`, is a disagreement surfaced at presentation.
const DISAGREEMENT_THRESHOLD: f64 = 0.3;
/// Lines around the anchor, as in CHECK's +/-2 line symbol match.
const CONTEXT: usize = 2;
/// Longest excerpt sent per anchor.
const MAX_LINES: usize = 60;
/// Anchors per request: two questions each, within Cloudflare's 64.
const CHUNK: usize = clef::MAX_QUESTIONS / 2;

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

/// Numbered lines `start-2..=end+2` of a relative anchor inside the canonical `root`;
/// `Err` when the anchor does not parse, resolves outside `root` (`..`, absolute or
/// through a symlink), the file is missing or non-text, or `start` is past EOF.
fn excerpt(root: &Path, anchor: &str) -> Result<String, &'static str> {
    const FORMAT: &str = "not path:line or path:start-end";
    const OUTSIDE: &str = "outside the worktree";
    let (path, range) = anchor.rsplit_once(':').ok_or(FORMAT)?;
    let (start, end) = range.split_once('-').unwrap_or((range, range));
    let (Ok(start), Ok(end)) = (start.parse::<usize>(), end.parse::<usize>()) else {
        return Err(FORMAT);
    };
    if start == 0 || end < start {
        return Err(FORMAT);
    }
    let path = Path::new(path);
    if !(path.components()).all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(OUTSIDE);
    }
    let Ok(real) = root.join(path).canonicalize() else {
        return Err("missing file");
    };
    if !real.starts_with(root) {
        return Err(OUTSIDE);
    }
    let Ok(text) = fs::read_to_string(real) else {
        return Err("unreadable file");
    };
    let first = start.saturating_sub(CONTEXT).max(1);
    let last = end
        .saturating_add(CONTEXT)
        .min(first.saturating_add(MAX_LINES - 1));
    let lines: Vec<String> = (text.lines().enumerate())
        .map(|(i, line)| (i + 1, line))
        .filter(|(n, _)| (first..=last).contains(n))
        .map(|(n, line)| format!("{n}: {line}"))
        .collect();
    if lines.is_empty() {
        return Err("start line past end of file");
    }
    Ok(lines.join("\n"))
}

/// An anchor sent to the judge: its claim index, the claim and its excerpt.
type Sent<'a> = (usize, &'a Claim, Option<String>);

/// One request: per anchor `i`, one `verifiable_<i>` and one `supported_<i>` noul.
pub fn questions(sent: &[Sent]) -> Value {
    let state: Vec<Value> = sent
        .iter()
        .map(|(_, c, content)| {
            json!({
                "anchor": c.anchor,
                "claim": c.claim,
                "mechanical": if c.verified { "pass" } else { "fail" },
                "content": content,
            })
        })
        .collect();
    let mut questions = Map::new();
    for (i, c, _) in sent {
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

/// One request per 32 anchors, answers merged; any failed or incomplete
/// request is the fallback reason.
fn ask_all(ctx: &Ctx, sent: &[Sent]) -> Result<Value, String> {
    let mut merged = Map::new();
    for chunk in sent.chunks(CHUNK) {
        let answers = ctx.ask(&questions(chunk))?;
        let complete = chunk.iter().all(|(i, ..)| {
            ["verifiable", "supported"]
                .iter()
                .all(|q| noul(&answers, &format!("{q}_{i}")).is_some())
        });
        if !complete {
            return Err(
                "answer lacks a `verifiable_<i>` and `supported_<i>` noul per anchor".into(),
            );
        }
        merged.extend(answers.as_object().cloned().unwrap_or_default());
    }
    Ok(Value::Object(merged))
}

/// `fail` when any mechanical FAIL stands (`verifiable` or `supported` noul
/// at or below the stop threshold, or no answers); else `pass_with_notes`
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
        match (c.verified, verifiable, supported) {
            (false, Some(v), Some(s)) if v > STOP_THRESHOLD && s > STOP_THRESHOLD => {
                flag("verifiable", v);
            }
            (false, ..) => failed = true,
            (true, Some(v), _) if v <= DISAGREEMENT_THRESHOLD => flag("verifiable", v),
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
    .map_err(|error| {
        let hint = r#"write {"claims": [{"anchor": "src/x.rs:12", "claim": "...", "verified": true}]}, then rerun"#;
        Outcome::fail(Code::Invalid, error, hint)
    })
}

/// Splits the claims into sendable excerpts and rejected anchors with their reason.
fn excerpts<'a>(ctx: &Ctx, claims: &'a [Claim]) -> (Vec<Sent<'a>>, Vec<Value>) {
    let root =
        (ctx.session.worktree.canonicalize()).unwrap_or_else(|_| ctx.session.worktree.clone());
    let mut sent = Vec::new();
    let mut rejected = Vec::new();
    for (i, c) in claims.iter().enumerate() {
        match excerpt(&root, &c.anchor) {
            Ok(content) => sent.push((i, c, Some(content))),
            Err(reason) => rejected.push(json!({ "anchor": c.anchor, "reason": reason })),
        }
    }
    (sent, rejected)
}

/// Runs `hwo gate citation`: one Clef call per 32 anchors, else fallback
/// (the mechanical verdict stands); a rejected anchor is reported, not sent, and fails the gate.
pub fn run(ctx: &Ctx, args: &Args) -> Result<Outcome, Outcome> {
    let claims = load(&args.claims)?;
    let (sent, rejected) = excerpts(ctx, &claims);
    let (answers, error) = if sent.is_empty() {
        (Value::Null, None)
    } else {
        match ask_all(ctx, &sent) {
            Ok(answers) => (answers, None),
            Err(error) => (Value::Null, Some(error)),
        }
    };
    let judged = (!answers.is_null()).then_some(&answers);
    let proposal = if rejected.is_empty() && claims.iter().all(|c| c.verified) {
        "pass"
    } else {
        "fail"
    };
    let (verdict, disagreements) = decide(&claims, judged);
    let verdict = if rejected.is_empty() { verdict } else { "fail" };
    let row = json!({
        "issue": issue_field(&ctx.session.issues()),
        "verdict": verdict,
        "disagreements": disagreements,
        "wording_version": WORDING_VERSION,
    });
    Report {
        gate: "citation",
        stop: verdict == "fail",
        decision: verdict,
        proposal: json!(proposal),
        answers,
        error,
        disagreement: Some(!disagreements.is_empty()),
        extra: json!({
            "verdict": verdict,
            "disagreements": disagreements,
            "rejected_anchors": rejected,
        }),
    }
    .emit(ctx, row)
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
        let answers = json!({"verifiable_0": {"noul": 0.31}, "supported_0": {"noul": 0.31}});

        // Act
        let (verdict, disagreements) = decide(&claims, Some(&answers));

        // Assert
        assert_eq!(verdict, "pass_with_notes");
        assert_eq!(disagreements[0]["mechanical"], "fail");
    }

    #[test]
    fn an_unsupported_claim_keeps_a_mechanical_fail() {
        // Arrange
        let claims = [claim("main.rs:3", false)];
        let answers = json!({"verifiable_0": {"noul": 0.96}, "supported_0": {"noul": 0.017}});

        // Act
        let (verdict, _) = decide(&claims, Some(&answers));

        // Assert
        assert_eq!(verdict, "fail");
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
        let (a, b) = (claim("a.rs:1", false), claim("b.rs:2", true));
        let sent = [(0, &a, Some("1: x".to_string())), (3, &b, None)];

        // Act
        let body = questions(&sent);

        // Assert
        assert_eq!(body["questions"].as_object().unwrap().len(), 4);
        let q = body["questions"]["verifiable_3"]["instructions"]
            .as_str()
            .unwrap();
        assert!(q.starts_with(VERIFIABLE) && q.ends_with("Anchor 3: `b.rs:2`."));
        assert_eq!(body["state"]["citations"][0]["mechanical"], "fail");
        assert_eq!(body["state"]["citations"][1]["content"], Value::Null);
    }

    #[test]
    fn requests_stay_within_64_questions() {
        // Arrange
        let c = claim("a.rs:1", true);
        let sent: Vec<Sent> = (0..33).map(|i| (i, &c, None)).collect();

        // Act
        let sizes: Vec<usize> = (sent.chunks(CHUNK))
            .map(|chunk| questions(chunk)["questions"].as_object().unwrap().len())
            .collect();

        // Assert
        assert_eq!(sizes, [64, 2]);
    }

    #[test]
    fn excerpt_numbers_lines_around_the_anchor() {
        // Arrange
        let dir = tempfile::TempDir::new().unwrap();
        let text: String = (1..=10).map(|n| format!("l{n}\n")).collect();
        fs::write(dir.path().join("f.rs"), text).unwrap();
        let root = dir.path().canonicalize().unwrap();

        // Act / Assert
        assert_eq!(excerpt(&root, "f.rs:1").unwrap(), "1: l1\n2: l2\n3: l3");
        assert_eq!(excerpt(&root, "f.rs:5-6").unwrap().lines().count(), 6);
        assert_eq!(excerpt(&root, "./f.rs:1"), excerpt(&root, "f.rs:1"));
        assert_eq!(excerpt(&root, "gone.rs:1"), Err("missing file"));
    }

    #[test]
    fn excerpt_rejects_a_non_utf8_file() {
        // Arrange
        let dir = tempfile::TempDir::new().unwrap();
        fs::write(dir.path().join("bin.rs"), [0xff, 0xfe, 0x00]).unwrap();
        let root = dir.path().canonicalize().unwrap();

        // Act / Assert
        assert_eq!(excerpt(&root, "bin.rs:1"), Err("unreadable file"));
    }

    #[test]
    fn excerpt_saturates_line_numbers_near_usize_max() {
        // Arrange
        let dir = tempfile::TempDir::new().unwrap();
        fs::write(dir.path().join("f.rs"), "l1\n").unwrap();
        let root = dir.path().canonicalize().unwrap();
        let max = usize::MAX;

        // Act
        let single = excerpt(&root, &format!("f.rs:{max}"));
        let range = excerpt(&root, &format!("f.rs:{}-{max}", max - 1));

        // Assert
        assert_eq!(single, Err("start line past end of file"));
        assert_eq!(range, Err("start line past end of file"));
    }

    #[test]
    fn excerpt_rejects_bad_or_escaping_anchors() {
        // Arrange
        let dir = tempfile::TempDir::new().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link.rs")).unwrap();
        let root = dir.path().canonicalize().unwrap();

        // Act / Assert
        for anchor in ["f.rs", "f.rs:0", "f.rs:3-1", "f.rs:x"] {
            assert_eq!(
                excerpt(&root, anchor),
                Err("not path:line or path:start-end")
            );
        }
        for anchor in ["../f.rs:1", "/etc/hosts:1", "link.rs:1"] {
            assert_eq!(
                excerpt(&root, anchor),
                Err("outside the worktree"),
                "{anchor}"
            );
        }
    }
}

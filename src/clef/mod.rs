// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Clef client: request, retry, redaction (SPEC §5).
//!
//! Body normalizations and hint texts are ported from
//! `decisions-judge-mcp/schema.mjs`; request and retry behavior from
//! `decisions-judge-mcp/providers/clef.mjs`.

mod client;
mod images;
mod normalize;
mod validate;

pub use client::{CallError, Clef};
pub use images::load_images;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::session::Repo;
use crate::{Code, Outcome, log};

use normalize::normalize_body;

/// Model selectors accepted by Cloudflare; `model` is always sent in the body.
pub const MODELS: [&str; 3] = ["clef", "clef-2", "clef-flash"];
const DEFAULT_MODEL: &str = "clef-2";
/// Cloudflare accepts 1 to 64 questions per request.
const MAX_QUESTIONS: usize = 64;

#[derive(clap::Args)]
#[command(
    after_help = "Third-party reports describe clef-2 as order-sensitive across images; \
add a \"none\" option to any choice across images as a precaution.\n\n\
Questions: a map of name to {type, instructions, criteria}. No other fields.\n\
  noul    yes/no probability; criteria optional: {\"true\": \"...\", \"false\": \"...\"}\n\
  choice  pick one; criteria required: {option: description}, 2 to 255 options\n\
  score   rate on ordered levels; criteria required: array of 2 to 10 level descriptions, lowest first\n\
          not supported with --image\n\n\
Example: echo '{\"state\":{\"diff\":\"+1 line\"},\"questions\":{\"is_bug\":{\"type\":\"noul\",\"instructions\":\"Is this a defect?\"},\"lang\":{\"type\":\"choice\",\"instructions\":\"Which language?\",\"criteria\":{\"rust\":\"written in Rust\",\"go\":\"written in Go\"}},\"impact\":{\"type\":\"score\",\"instructions\":\"How severe is the impact?\",\"criteria\":[\"minor\",\"major\"]}}}' | hwo judge -"
)]
pub struct JudgeArgs {
    /// Body `{state, questions}` as a JSON file, or `-` for stdin (default)
    input: Option<PathBuf>,
    /// Clef model; default: HWO_MODEL, else clef-2
    #[arg(long, value_parser = MODELS)]
    model: Option<String>,
    /// PNG, JPEG or WebP file; questions refer to "image 1", "image 2" in order
    #[arg(long = "image", value_name = "PATH")]
    images: Vec<PathBuf>,
    /// Time budget in seconds, retries included (default 30, 60 with images)
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u64>,
}

/// Invalid input: exit 2 with the error and the exact fix.
fn invalid(error: impl Into<String>, hint: impl Into<String>) -> Outcome {
    Outcome::fail(Code::Invalid, error, hint)
}

/// `hwo judge`: validate, normalize, load images, then one Clef request.
/// Every call is logged, bodies rejected with exit 2 included.
pub fn judge(args: &JudgeArgs) -> Outcome {
    let repo = Repo::discover().ok();
    let session = repo
        .as_ref()
        .and_then(Repo::current_id)
        .map(|id| id.to_string());
    let (model, body, normalized) = match prepare(args) {
        Ok(prepared) => prepared,
        Err(outcome) => {
            if let Outcome::Fail { error, .. } = &outcome {
                // Best effort: the `{error, hint}` stderr shape has no room for a log error.
                let row = json!({ "stage": "judge", "session": session, "rejected": error, "fallback": false });
                let _ = log::append(row, repo.as_ref());
            }
            return outcome;
        }
    };
    let result = Clef::new(model).call(&body, args.timeout.map(Duration::from_secs));
    if let Err(CallError::TokenLimit { required, maximum }) = &result {
        let error =
            format!("clef request requires {required} tokens; {model} accepts at most {maximum}");
        let hint = format!(
            "shorten the judge state; the request needs {required} tokens but the model's maximum is {maximum}"
        );
        let row =
            json!({ "stage": "judge", "session": session, "rejected": error, "fallback": false });
        let _ = log::append(row, repo.as_ref());
        return invalid(error, hint);
    }
    let error = result.as_ref().err().map(|e| e.fallback());
    let mut row = json!({
        "stage": "judge",
        "session": session,
        "model": model,
        "normalized": normalized,
        "fallback": result.is_err(),
    });
    if let Some(error) = &error {
        row["error"] = json!(error);
    }
    let (code, mut out) = match result {
        Ok(mut out) => {
            out["normalized"] = json!(normalized);
            (Code::Ok, out)
        }
        Err(error) => (
            Code::Unavailable,
            json!({ "fallback": true, "error": error.fallback() }),
        ),
    };
    if let Err(e) = log::append(row, repo.as_ref()) {
        out["log_error"] = json!(e.to_string());
    }
    Outcome::Report(code, out)
}

/// Model, request body (images included) and applied normalizations; `Err` exits 2.
fn prepare(args: &JudgeArgs) -> Result<(&'static str, Value, Vec<String>), Outcome> {
    let model = resolve_model(args.model.as_deref(), std::env::var("HWO_MODEL").ok())?;
    let text = read_input(args.input.as_deref())
        .map_err(|e| invalid(e, "pass a readable JSON file path, or `-` to read stdin"))?;
    const BODY_CAP: usize = 256 * 1024;
    if text.len() > BODY_CAP {
        return Err(invalid(
            format!(
                "judge body is {} bytes; the limit is {} bytes (256 KiB)",
                text.len(),
                BODY_CAP
            ),
            "trim the state or split the questions across several judge calls",
        ));
    }
    let body: Value = serde_json::from_str(&text).map_err(|e| {
        invalid(
            format!("judge body is not valid JSON: {e}"),
            r#"send one JSON object {"state": ..., "questions": {name: {type, instructions, criteria?}}}"#,
        )
    })?;
    let (mut request, normalized) = normalize_body(body)?;
    let images = load_images(&args.images, model)?;
    if !images.is_empty() {
        let scores: Vec<&String> = request["questions"]
            .as_object()
            .expect("normalize_body always maps questions")
            .into_iter()
            .filter(|(_, q)| q["type"] == "score")
            .map(|(k, _)| k)
            .collect();
        if !scores.is_empty() {
            let names = scores
                .iter()
                .map(|s| format!("\"{s}\""))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(invalid(
                format!("score question(s) {names} cannot be judged with images"),
                "score questions are not supported with images; drop --image or change the type",
            ));
        }
        request.insert("images".into(), json!(images));
    }
    Ok((model, Value::Object(request), normalized))
}

fn read_input(path: Option<&Path>) -> Result<String, String> {
    let mut text = String::new();
    match path.filter(|p| *p != Path::new("-")) {
        None => std::io::stdin().read_to_string(&mut text).map(|_| text),
        Some(p) => std::fs::read_to_string(p),
    }
    .map_err(|e| format!("cannot read judge body: {e}"))
}

/// `--model` > `HWO_MODEL` > clef-2.
pub fn resolve_model(flag: Option<&str>, env: Option<String>) -> Result<&'static str, Outcome> {
    let Some(name) = flag.map(str::to_string).or(env.filter(|v| !v.is_empty())) else {
        return Ok(DEFAULT_MODEL);
    };
    MODELS.into_iter().find(|m| *m == name).ok_or_else(|| {
        invalid(
            format!("unknown model \"{name}\""),
            "set HWO_MODEL or --model to clef, clef-2 or clef-flash",
        )
    })
}

/// `(code, hint)` of a failed outcome.
#[cfg(test)]
pub(crate) fn hint_of(outcome: Outcome) -> (Code, String) {
    match outcome {
        Outcome::Fail { code, hint, .. } => (code, hint),
        Outcome::Report(..) => panic!("expected a failure"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_resolution_prefers_flag_then_env_then_clef_2() {
        // Arrange / Act / Assert
        assert_eq!(
            resolve_model(Some("clef"), Some("clef-flash".into())).unwrap(),
            "clef"
        );
        assert_eq!(
            resolve_model(None, Some("clef-flash".into())).unwrap(),
            "clef-flash"
        );
        assert_eq!(resolve_model(None, None).unwrap(), "clef-2");
    }

    #[test]
    fn unknown_env_model_is_invalid() {
        // Arrange / Act
        let (code, hint) = hint_of(resolve_model(None, Some("gpt".into())).unwrap_err());

        // Assert
        assert_eq!(code, Code::Invalid);
        assert!(hint.contains("HWO_MODEL"));
    }
}

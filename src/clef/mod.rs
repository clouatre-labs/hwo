// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Clef client: request, retry, redaction (SPEC §5).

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

const DEFAULT_MODEL: &str = "clef-2";
/// The question shapes: the fix for a fault found here, a reminder on an API rejection.
const SHAPE: &str = r#"send questions as {name: question}, no "/" in a name; a question is {"type": "noul", "instructions": "...", "criteria": {"true": "...", "false": "..."} (optional)}, {"type": "choice", "instructions": "...", "criteria": {option: description}} or {"type": "score", "instructions": "...", "criteria": [level descriptions, lowest first]}, no other fields; on "No route for that URI" check --model or HWO_MODEL"#;

#[derive(clap::Args)]
#[command(
    after_help = "Images: when each image needs its own answer, send one image per request; with many \
images in one request, Clef can answer from the wrong one. To compare images, ask one choice \
question across them, with a \"none\" option.\n\n\
Questions: a map of name to {type, instructions, criteria}. No other fields.\n\
  noul    yes/no probability; criteria optional: {\"true\": \"...\", \"false\": \"...\"}\n\
  choice  pick one; criteria required: {option: description}\n\
  score   rate on ordered levels; criteria required: array of 2 to 10 level descriptions, lowest first\n\n\
Example: echo '{\"state\":{\"diff\":\"+1 line\"},\"questions\":{\"is_bug\":{\"type\":\"noul\",\"instructions\":\"Is this a defect?\",\"criteria\":{\"true\":\"a case that worked now fails, such as an off-by-one index\",\"false\":\"behavior is as intended, such as a renamed variable\"}},\"lang\":{\"type\":\"choice\",\"instructions\":\"Which language?\",\"criteria\":{\"rust\":\"written in Rust\",\"go\":\"written in Go\"}},\"impact\":{\"type\":\"score\",\"instructions\":\"How severe is the impact?\",\"criteria\":[\"minor\",\"major\"]}}}' | hwo judge -"
)]
pub struct JudgeArgs {
    /// Body `{state, questions}` as a JSON file, or `-` for stdin (default)
    input: Option<PathBuf>,
    /// Clef model, any clef* name; default: HWO_MODEL, else clef-2
    #[arg(long)]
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
/// Every call is logged, input rejected with exit 2 here or by the API included.
pub fn judge(args: &JudgeArgs) -> Outcome {
    let repo = Repo::discover().ok();
    let session = repo
        .as_ref()
        .and_then(Repo::current_id)
        .map(|id| id.to_string());
    let rejected = |outcome: Outcome| {
        if let Outcome::Fail { error, .. } = &outcome {
            // Best effort: the `{error, hint}` stderr shape has no room for a log error.
            let row = json!({ "stage": "judge", "session": session, "rejected": error, "fallback": false });
            let _ = log::append(row, repo.as_ref());
        }
        outcome
    };
    let (model, body, normalized) = match prepare(args) {
        Ok(prepared) => prepared,
        Err(outcome) => return rejected(outcome),
    };
    let clef = Clef::new(model);
    let result = clef.call(&body, args.timeout.map(Duration::from_secs));
    if let Err(CallError {
        rejected: true,
        text,
    }) = &result
    {
        return rejected(invalid(text, format!("fix what `error` names; {SHAPE}")));
    }
    let mut row = json!({
        "stage": "judge",
        "session": session,
        "model": clef.model,
        "normalized": normalized,
        "fallback": result.is_err(),
    });
    if let Err(error) = &result {
        row["error"] = json!(error.text);
    }
    let (code, mut out) = match result {
        Ok(mut out) => {
            out["normalized"] = json!(normalized);
            (Code::Ok, out)
        }
        Err(error) => (
            Code::Unavailable,
            json!({ "fallback": true, "error": error.text }),
        ),
    };
    if let Err(e) = log::append(row, repo.as_ref()) {
        out["log_error"] = json!(e.to_string());
    }
    Outcome::Report(code, out)
}

/// Model, request body (images included) and applied normalizations; `Err` exits 2.
fn prepare(args: &JudgeArgs) -> Result<(String, Value, Vec<String>), Outcome> {
    let model = resolve_model(args.model.as_deref(), std::env::var("HWO_MODEL").ok())?;
    let text = read_input(args.input.as_deref())
        .map_err(|e| invalid(e, "pass a readable JSON file path, or `-` to read stdin"))?;
    let body: Value = serde_json::from_str(&text).map_err(|e| {
        invalid(
            format!("judge body is not valid JSON: {e}"),
            r#"send one JSON object {"state": ..., "questions": {name: {type, instructions, criteria?}}}"#,
        )
    })?;
    let (mut request, normalized) = normalize_body(body)?;
    let images = load_images(&args.images)?;
    if !images.is_empty() {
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

/// `--model` > `HWO_MODEL` > clef-2. The name becomes a URL path segment, so
/// only `clef[a-z0-9-]*` passes; the API knows which of those exist.
pub fn resolve_model(flag: Option<&str>, env: Option<String>) -> Result<String, Outcome> {
    let Some(name) = flag.map(str::to_string).or(env.filter(|v| !v.is_empty())) else {
        return Ok(DEFAULT_MODEL.to_string());
    };
    let allowed = |c: char| matches!(c, 'a'..='z' | '0'..='9' | '-');
    if !(name.strip_prefix("clef")).is_some_and(|rest| rest.chars().all(allowed)) {
        return Err(invalid(
            format!("unknown model \"{name}\""),
            "set --model or HWO_MODEL to a Clef model name such as clef-2",
        ));
    }
    Ok(name)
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
    fn a_model_name_is_clef_plus_lowercase_digits_and_dashes() {
        // Arrange / Act / Assert
        assert_eq!(resolve_model(Some("clef-3"), None).unwrap(), "clef-3");
        for name in ["gpt", "clef/../x"] {
            assert!(resolve_model(Some(name), None).is_err(), "{name}");
        }
    }
}

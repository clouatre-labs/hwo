// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Clef client: request, retry, redaction (SPEC §5).
//!
//! Body normalizations and hint texts are ported from
//! `decisions-judge-mcp/schema.mjs`; request and retry behavior from
//! `decisions-judge-mcp/providers/clef.mjs`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

use crate::session::Repo;
use crate::{Code, Outcome, log};

/// Model selectors accepted by Cloudflare; `model` is always sent in the body.
pub const MODELS: [&str; 3] = ["clef", "clef-2", "clef-flash"];
const DEFAULT_MODEL: &str = "clef-2";
/// Cloudflare accepts 1 to 64 questions per request.
pub const MAX_QUESTIONS: usize = 64;
/// Retries after the first attempt, on 429 and transport errors only.
const RETRIES: u32 = 2;
const BACKOFF: Duration = Duration::from_millis(500);
const RETRY_AFTER_MAX: Duration = Duration::from_secs(10);
/// Cloudflare 429 error codes for an exhausted daily allocation: never retried.
const QUOTA_CODES: [u64; 2] = [3036, 4006];
const API: &str = "https://api.cloudflare.com/client/v4/accounts";
/// API base override; tests point it at a local listener, never set in production.
const API_BASE_ENV: &str = "HWO_API_BASE";
const NO_CREDENTIALS: &str = "CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID must both be set";
const MIB: u64 = 1024 * 1024;

const MAP_HINT: &str =
    r#"expected a map of named question specs; use {name: {type: "noul", instructions: "..."}}"#;
const CRITERIA_HINT: &str =
    r#""criteria" must be an object, an array of at least two level descriptions, or null"#;

#[derive(clap::Args)]
#[command(
    after_help = "clef-2 is sensitive to image order and picks a wrong image when no abstention option exists: \
add a \"none\" option to any choice across images.\n\n\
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
    let (model, body, normalized) = match prepare(args) {
        Ok(prepared) => prepared,
        Err(outcome) => {
            if let Outcome::Fail { error, .. } = &outcome {
                // Best effort: the `{error, hint}` stderr shape has no room for a log error.
                let row = json!({ "stage": "judge", "rejected": error, "fallback": false });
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
        let row = json!({ "stage": "judge", "rejected": error, "fallback": false });
        let _ = log::append(row, repo.as_ref());
        return invalid(error, hint);
    }
    let error = result.as_ref().err().map(|e| e.fallback());
    let mut row = json!({
        "stage": "judge",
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

/// Cloudflare credentials from `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID`.
struct Credentials {
    token: String,
    account_id: String,
}

/// Both values set and non-empty, else `None` (fallback, not an error).
fn credentials() -> Option<Credentials> {
    let get = |k| std::env::var(k).ok().map(|v: String| v.trim().to_string());
    let token = get("CLOUDFLARE_API_TOKEN").filter(|v| !v.is_empty())?;
    let account_id = get("CLOUDFLARE_ACCOUNT_ID").filter(|v| !v.is_empty())?;
    Some(Credentials { token, account_id })
}

/// Replace token and account id occurrences so secrets never surface.
fn redact(text: &str, creds: &Credentials) -> String {
    text.replace(&creds.token, "[redacted]")
        .replace(&creds.account_id, "[redacted]")
}

/// Validate `{state, questions}` and apply the decisions-judge shape
/// normalizations; returns the request object and the applied ones.
fn normalize_body(body: Value) -> Result<(Map<String, Value>, Vec<String>), Outcome> {
    let Value::Object(mut body) = body else {
        return Err(invalid(
            "judge body must be a JSON object",
            r#"send {"state": ..., "questions": {name: {type, instructions, criteria?}}}"#,
        ));
    };
    if let Some(key) = body.keys().find(|k| *k != "state" && *k != "questions") {
        let hint = match key.as_str() {
            "images" => {
                "remove \"images\"; pass each file with --image <path> and refer to it as \"image 1\", \"image 2\" in order"
            }
            "model" => "remove \"model\"; pass --model clef|clef-2|clef-flash",
            _ => r#"use only "state" and "questions""#,
        };
        return Err(invalid(format!("unrecognized field \"{key}\""), hint));
    }
    if !matches!(
        body.get("state"),
        Some(Value::Object(_) | Value::Array(_) | Value::String(_))
    ) {
        return Err(invalid(
            "\"state\" is missing or not an object, array, or string",
            "add \"state\": the application state the questions judge, as a JSON object, array, or string",
        ));
    }
    let Some(questions) = body.remove("questions") else {
        return Err(invalid(
            "\"questions\" is missing or not an object",
            MAP_HINT,
        ));
    };
    let mut normalized = Vec::new();
    let questions = match questions {
        Value::Object(questions) => questions,
        Value::Array(entries) => {
            let (map, messages) = array_questions_to_map(entries)?;
            normalized = messages;
            map
        }
        _ => {
            return Err(invalid(
                "\"questions\" is neither an object nor an array",
                r#"send questions as an object {name: {type, instructions, criteria?}} or as an array [{id or name, type, instructions, criteria?}]"#,
            ));
        }
    };
    let (out, more) = normalize_questions(questions)?;
    normalized.extend(more);
    body.insert("questions".into(), Value::Object(out));
    Ok((body, normalized))
}

/// Convert array-form questions to a map keyed by the first string-valued
/// `id` or `name` field of each entry; duplicate keys are rejected.
fn array_questions_to_map(
    entries: Vec<Value>,
) -> Result<(Map<String, Value>, Vec<String>), Outcome> {
    let mut out = Map::new();
    let mut first: Vec<(String, usize)> = Vec::new();
    let mut normalized = Vec::new();
    for (i, mut entry) in entries.into_iter().enumerate() {
        let key = entry
            .as_object()
            .and_then(|o| {
                o.get("id")
                    .filter(|v| v.is_string())
                    .or_else(|| o.get("name").filter(|v| v.is_string()))
                    .and_then(Value::as_str)
            })
            .map(str::to_string)
            .ok_or_else(|| {
                invalid(
                    format!("array question at index {i} lacks a string \"id\" or \"name\""),
                    format!(
                        r#"add "id" or "name" to questions[{i}]; or send a map {{name: {{type, instructions, criteria?}}}}"#
                    ),
                )
            })?;
        if let Some(&(_, j)) = first.iter().find(|(k, _)| *k == key) {
            return Err(invalid(
                format!("array questions have duplicate key \"{key}\" at index {j} and {i}"),
                "remove the duplicate or rename one of the questions",
            ));
        }
        first.push((key.clone(), i));
        if let Some(spec) = entry.as_object_mut() {
            spec.remove("id");
            spec.remove("name");
        }
        normalized.push(format!("array questions normalized to map keyed by {key}"));
        out.insert(key, entry);
    }
    Ok((out, normalized))
}

/// Normalizes and validates each question spec; enforces the entry-count limits.
fn normalize_questions(
    questions: Map<String, Value>,
) -> Result<(Map<String, Value>, Vec<String>), Outcome> {
    if questions.is_empty() {
        return Err(invalid("\"questions\" is empty", MAP_HINT));
    }
    if questions.len() > MAX_QUESTIONS {
        return Err(invalid(
            format!(
                "\"questions\" has {} entries; Cloudflare accepts at most {MAX_QUESTIONS}",
                questions.len()
            ),
            "split the questions across several judge calls of at most 64 each",
        ));
    }
    let mut normalized = Vec::new();
    let mut out = Map::new();
    let mut failures: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for (name, spec) in questions {
        let spec = normalize_spec(&name, spec, &mut normalized);
        if let Err(faults) = validate_spec(&name, &spec) {
            failures.push((name, faults));
            continue;
        }
        out.insert(name, spec);
    }
    if !failures.is_empty() {
        let refs = failures
            .iter()
            .map(|(n, faults)| format!("questions.{}{}", n, faults[0].0))
            .collect::<Vec<_>>()
            .join(", ");
        let hint = failures
            .iter()
            .map(|(n, faults)| {
                faults
                    .iter()
                    .map(|(f, h)| format!("questions.{n}{f}: {h}"))
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .collect::<Vec<_>>()
            .join("; ");
        return Err(if failures.len() == 1 {
            let (name, faults) = &failures[0];
            if faults.len() == 1 {
                let (field, hint) = &faults[0];
                invalid(
                    format!("invalid question at questions.{name}{field}"),
                    hint.clone(),
                )
            } else {
                invalid(format!("invalid question at questions.{name}"), hint)
            }
        } else {
            invalid(format!("invalid questions at {refs}"), hint)
        });
    }
    Ok((out, normalized))
}

/// Port of `normalizeSpec`: drop null criteria, rewrite noul `{yes, no}` to
/// `{true, false}`, infer a missing type from the criteria shape.
fn normalize_spec(name: &str, spec: Value, normalized: &mut Vec<String>) -> Value {
    let Value::Object(mut spec) = spec else {
        return spec;
    };
    if spec.get("criteria") == Some(&Value::Null) {
        spec.remove("criteria");
        normalized.push(format!("{name}: dropped null criteria"));
    }
    let keys = criteria_keys(&spec);
    let yes_no = keys.as_deref() == Some("no,yes");
    let inferred = match spec.get("criteria") {
        _ if spec.contains_key("type") => None,
        Some(Value::Array(a)) if a.len() >= 2 => Some("score"),
        _ if keys.as_deref() == Some("false,true") || yes_no => Some("noul"),
        Some(Value::Object(_)) => Some("choice"),
        _ => None,
    };
    if let Some(t) = inferred {
        spec.insert("type".into(), json!(t));
        normalized.push(format!("{name}: inferred type {t}"));
    }
    if yes_no
        && spec.get("type") == Some(&json!("noul"))
        && let Some(Value::Object(c)) = spec.get_mut("criteria")
    {
        let yes = c.remove("yes").unwrap_or_default();
        let no = c.remove("no").unwrap_or_default();
        c.insert("true".into(), yes);
        c.insert("false".into(), no);
        normalized.push(format!(
            "{name}: noul criteria yes/no rewritten to true/false"
        ));
    }
    Value::Object(spec)
}

/// Sorted, comma-joined keys of an all-string criteria object, else `None`.
fn criteria_keys(spec: &Map<String, Value>) -> Option<String> {
    match spec.get("criteria") {
        Some(Value::Object(c)) if c.values().all(Value::is_string) => {
            let mut keys: Vec<&str> = c.keys().map(String::as_str).collect();
            keys.sort_unstable();
            Some(keys.join(","))
        }
        _ => None,
    }
}

/// Port of the zod spec and `specRefinements`: collects every fault of one
/// question as `(field path, hint)` pairs; `Err(vec![])` is never returned.
fn validate_spec(name: &str, spec: &Value) -> Result<(), Vec<(String, String)>> {
    let fault = |field: &str, hint: &str| (field.to_string(), hint.to_string());
    let Value::Object(spec) = spec else {
        let hint = if matches!(name, "type" | "instructions" | "criteria") {
            r#"expected a map of named question specs; wrap the question as {name: {type: "noul", instructions: "..."}}"#
        } else {
            MAP_HINT
        };
        return Err(vec![fault("", hint)]);
    };
    let mut faults = Vec::new();
    let mut unknown: Vec<&String> = spec
        .keys()
        .filter(|k| !matches!(k.as_str(), "type" | "instructions" | "criteria"))
        .collect();
    unknown.sort();
    for key in unknown {
        let hint = if key == "choice" || key == "choices" {
            format!(r#"use "criteria", not "{key}""#)
        } else if key == "options" {
            r#"use "criteria", not "options": {option: description}"#.to_string()
        } else if key == "question" {
            r#"use "instructions" for the question text; only "type", "instructions", "criteria" are allowed"#.to_string()
        } else {
            format!(r#"unrecognized field "{key}"; use "type", "instructions", "criteria""#)
        };
        faults.push(fault(&format!(".{key}"), &hint));
    }
    let criteria = spec.get("criteria");
    match criteria {
        Some(Value::Object(c)) if c.len() > 255 => faults.push(fault(
            ".criteria",
            "choice criteria supports at most 255 options; reduce options or split into multiple choice questions",
        )),
        Some(Value::Array(a)) if a.len() > 10 => faults.push(fault(
            ".criteria",
            "score criteria supports 2 to 10 levels; reduce levels or split into multiple score questions",
        )),
        Some(_) if !matches!(criteria, Some(Value::Object(_) | Value::Array(_))) => {
            faults.push(fault(".criteria", CRITERIA_HINT));
        }
        _ => {}
    }
    let typ = validate_type(spec, &mut faults);
    if let Some(typ) = typ {
        validate_type_criteria(typ, criteria, &mut faults);
    }
    if faults.is_empty() {
        Ok(())
    } else {
        Err(faults)
    }
}

/// The question `type`, once it and its `instructions` are valid; collects
/// any type and instructions faults and returns the type when usable.
fn validate_type<'a>(
    spec: &'a Map<String, Value>,
    faults: &mut Vec<(String, String)>,
) -> Option<&'a str> {
    let fault = |field: &str, hint: &str| (field.to_string(), hint.to_string());
    let typ = match spec.get("type") {
        None if matches!(spec.get("criteria"), Some(Value::Array(_))) => {
            faults.push(fault(".criteria", CRITERIA_HINT));
            return None;
        }
        None => {
            faults.push(fault(".type", r#"missing "type" (noul|choice|score)"#));
            None
        }
        Some(Value::String(t)) if matches!(t.as_str(), "noul" | "choice" | "score") => {
            Some(t.as_str())
        }
        Some(_) => {
            faults.push(fault(
                ".type",
                r#""type" must be "noul", "choice" or "score""#,
            ));
            None
        }
    };
    match spec.get("instructions") {
        Some(Value::String(s)) if !s.is_empty() => {}
        Some(Value::Object(_) | Value::Array(_)) => {}
        None | Some(Value::Null) => {
            let hint = match typ {
                Some(t) => format!(
                    r#"{t} question requires "instructions"; add instructions text naming the question"#
                ),
                None =>
                    r#"the question requires "instructions"; add instructions text naming the question"#
                        .to_string(),
            };
            faults.push(fault(".instructions", &hint));
        }
        Some(_) => faults.push(fault(
            ".instructions",
            r#""instructions" must be a string or JSON structure naming the question"#,
        )),
    }
    typ
}

/// Checks `criteria` matches what the question `type` requires; collects
/// every criteria fault of the question.
fn validate_type_criteria(typ: &str, criteria: Option<&Value>, faults: &mut Vec<(String, String)>) {
    let fault = |field: &str, hint: &str| (field.to_string(), hint.to_string());
    match (typ, criteria) {
        ("choice", Some(Value::Object(c))) if c.len() < 2 => faults.push(fault(
            ".criteria",
            "choice criteria requires at least 2 options; add more options to the criteria map",
        )),
        ("choice", Some(Value::Object(_))) => {}
        ("choice", _) => faults.push(fault(
            ".criteria",
            r#"choice question requires "criteria" as an object of {option: description}; add criteria mapping each option name to a description"#,
        )),
        ("score", Some(Value::Array(a))) if a.len() >= 2 => {}
        ("score", _) => faults.push(fault(
            ".criteria",
            r#"score question requires "criteria" as an ordered array of 2 to 10 level descriptions; add criteria like ["low", "high"]"#,
        )),
        (_, None) => {}
        (_, Some(Value::Object(c)))
            if c.len() == 2
                && c.get("true").is_some_and(Value::is_string)
                && c.get("false").is_some_and(Value::is_string) => {}
        _ => faults.push(fault(
            ".criteria",
            "noul criteria must be an object of {true: description, false: description} (what yes and no mean); other shapes get HTTP 422 from the clef provider",
        )),
    }
}

/// Per-model limits: (max images, per-image bytes, total decoded bytes).
fn image_limits(model: &str) -> (usize, Option<u64>, u64) {
    match model {
        "clef-2" => (32, None, 16 * MIB),
        _ => (4, Some(4 * MIB), 8 * MIB),
    }
}

fn sniff_mime(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, rest @ ..] if rest.starts_with(b"WEBP") => {
            Some("image/webp")
        }
        _ => None,
    }
}

/// Check image file sizes against the model's limits.
fn check_image_sizes(model: &str, sizes: &[u64]) -> Result<(), Outcome> {
    let ((max, per_image, total), n) = (image_limits(model), sizes.len());
    if n > max {
        return Err(invalid(
            format!("{model} accepts at most {max} images per request; got {n}"),
            "pass fewer --image files or split the question into several judge calls",
        ));
    }
    if let Some(limit) = per_image
        && let Some((i, size)) = sizes.iter().enumerate().find(|(_, s)| **s > limit)
    {
        return Err(invalid(
            format!(
                "image {} is {size} bytes; {model} allows {} MiB per image",
                i + 1,
                limit / MIB
            ),
            "downscale or recompress the image, or pass --model clef-2 (or set HWO_MODEL=clef-2)",
        ));
    }
    let sum: u64 = sizes.iter().sum();
    if sum > total {
        return Err(invalid(
            format!(
                "images total {sum} bytes; {model} allows {} MiB in total",
                total / MIB
            ),
            "use smaller images or split them across several judge calls",
        ));
    }
    Ok(())
}

/// Size-check, sniff and encode images as data URLs, in `--image` order.
/// Deliberately no image dimension parsing (the 16 MP check): hwo is a local CLI with user-authored files.
pub fn load_images(paths: &[PathBuf], model: &str) -> Result<Vec<String>, Outcome> {
    let unreadable = |path: &Path, e: std::io::Error| {
        invalid(
            format!("cannot read image {}: {e}", path.display()),
            "pass an existing local PNG, JPEG or WebP file with --image <path>",
        )
    };
    let sizes = (paths.iter())
        .map(|p| Ok(std::fs::metadata(p).map_err(|e| unreadable(p, e))?.len()))
        .collect::<Result<Vec<_>, Outcome>>()?;
    check_image_sizes(model, &sizes)?;
    paths
        .iter()
        .map(|path| {
            let bytes = std::fs::read(path).map_err(|e| unreadable(path, e))?;
            let mime = sniff_mime(&bytes).ok_or_else(|| {
                invalid(
                    format!("{} is not a PNG, JPEG or WebP file", path.display()),
                    "convert the image to PNG, JPEG or WebP",
                )
            })?;
            Ok(format!("data:{mime};base64,{}", STANDARD.encode(&bytes)))
        })
        .collect()
}

/// Delay before retry `attempt + 1`, or `None` after the last retry: the
/// server's `Retry-After` when given, else a linear backoff.
fn retry_delay(retry_after: Option<Duration>, attempt: u32) -> Option<Duration> {
    (attempt < RETRIES).then(|| retry_after.unwrap_or(BACKOFF * (attempt + 1)))
}

/// `Retry-After` in seconds, as Cloudflare sends it, capped at 10 s.
fn retry_after(value: &str) -> Option<Duration> {
    let secs = value.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(secs).min(RETRY_AFTER_MAX))
}

/// A 429 whose `errors[].code` says the daily allocation is exhausted.
fn quota_exhausted(payload: &Value) -> bool {
    payload["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|e| e["code"].as_u64().is_some_and(|c| QUOTA_CODES.contains(&c)))
}

/// The clef call failed: either the provider rejected the request as too long
/// (exit 2 input error) or anything else (fallback, exit 3 environment error).
#[derive(Debug)]
pub enum CallError {
    /// HTTP 422 `Request requires N tokens; the maximum is M`.
    TokenLimit { required: u64, maximum: u64 },
    /// The redacted fallback reason.
    Other(String),
}

impl CallError {
    /// The fallback reason text; a token limit never reaches the fallback path.
    pub fn fallback(&self) -> String {
        match self {
            CallError::TokenLimit { .. } => "token limit".to_string(),
            CallError::Other(text) => text.clone(),
        }
    }
}

/// `Some((required, maximum))` when status is 422 and `errors[].message` says
/// `Request requires N tokens; the maximum is M`; `None` on any mismatch
/// (status, wording, non-numeric counts).
fn token_limit(status: u16, payload: &Value) -> Option<(u64, u64)> {
    if status != 422 {
        return None;
    }
    payload["errors"].as_array()?.iter().find_map(|e| {
        let text = e["message"].as_str()?.strip_prefix("Request requires ")?;
        let (required, text) = text.split_once(" tokens; the maximum is ")?;
        let text = text.strip_suffix(" tokens").unwrap_or(text);
        let text = text.strip_suffix('.').unwrap_or(text);
        let required = required.parse::<u64>().ok()?;
        let maximum = text.parse::<u64>().ok()?;
        Some((required, maximum))
    })
}

/// Unwrap the REST envelope to `{answers, model, usage}`; `success: false`
/// or a non-empty `errors` becomes the error text.
fn unwrap_envelope(status: u16, payload: &Value, model: &str) -> Result<Value, String> {
    let messages: Vec<String> = payload["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| {
            e["message"]
                .as_str()
                .map_or_else(|| e.to_string(), str::to_string)
        })
        .collect();
    let result = &payload["result"];
    if !messages.is_empty() || payload["success"] != json!(true) || !result["answers"].is_object() {
        let text = if messages.is_empty() {
            "cloudflare returned an unexpected response envelope".to_string()
        } else {
            messages.join("; ")
        };
        return Err(format!("{text} (HTTP {status})"));
    }
    Ok(json!({
        "answers": result["answers"],
        "model": result.get("model").cloned().unwrap_or_else(|| json!(model)),
        "usage": result["usage"],
    }))
}

/// The resolved model and one HTTP agent, shared by every request of the process.
pub struct Clef {
    pub model: &'static str,
    agent: ureq::Agent,
}

impl Clef {
    pub fn new(model: &'static str) -> Clef {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .new_agent();
        Clef { model, agent }
    }

    /// One request with `model` injected; retries share one `timeout` budget
    /// (default 30 s, 60 s with images). `Err` is a token limit (input) or
    /// the redacted fallback reason.
    pub fn call(&self, body: &Value, timeout: Option<Duration>) -> Result<Value, CallError> {
        let creds = credentials().ok_or_else(|| CallError::Other(NO_CREDENTIALS.to_string()))?;
        let mut body = body.clone();
        body["model"] = json!(self.model);
        let secs = if body.get("images").is_some() { 60 } else { 30 };
        let deadline = Instant::now() + timeout.unwrap_or(Duration::from_secs(secs));
        let left = || deadline.saturating_duration_since(Instant::now());
        let base = std::env::var(API_BASE_ENV).unwrap_or_else(|_| API.to_string());
        let url = [
            base,
            creds.account_id.clone(),
            "ai/run/@cf/cloudflare".into(),
            self.model.into(),
        ]
        .join("/");
        let mut attempt = 0;
        let result = loop {
            let sent = (self.agent.post(&url).config())
                .timeout_global(Some(left()))
                .build()
                .header("Authorization", &format!("Bearer {}", creds.token))
                .send_json(&body);
            let (delay, error) = match sent {
                Err(ureq::Error::Timeout(t)) => {
                    break Err(CallError::Other(format!("timeout: {t}")));
                }
                Err(e) => (retry_delay(None, attempt), CallError::Other(e.to_string())),
                Ok(mut response) => {
                    let status = response.status().as_u16();
                    let wait = (response.headers().get("retry-after"))
                        .and_then(|v| v.to_str().ok())
                        .and_then(retry_after);
                    let payload: Value = response.body_mut().read_json().unwrap_or(Value::Null);
                    let result = unwrap_envelope(status, &payload, self.model);
                    if status != 429 || quota_exhausted(&payload) {
                        if let Some((required, maximum)) = token_limit(status, &payload) {
                            break Err(CallError::TokenLimit { required, maximum });
                        }
                        break result.map_err(CallError::Other);
                    }
                    let error = result
                        .err()
                        .map(CallError::Other)
                        .unwrap_or_else(|| CallError::Other(format!("HTTP {status}")));
                    (retry_delay(wait, attempt), error)
                }
            };
            match delay.filter(|d| *d < left()) {
                Some(delay) => std::thread::sleep(delay),
                None => break Err(error),
            }
            attempt += 1;
        };
        result.map_err(|e| match e {
            other @ CallError::TokenLimit { .. } => other,
            CallError::Other(text) => CallError::Other(redact(&text, &creds)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(code, hint)` of a failed outcome.
    fn hint_of(outcome: Outcome) -> (Code, String) {
        match outcome {
            Outcome::Fail { code, hint, .. } => (code, hint),
            Outcome::Report(..) => panic!("expected a failure"),
        }
    }

    fn body_hint(body: Value) -> String {
        let (code, hint) = hint_of(normalize_body(body).unwrap_err());
        assert_eq!(code, Code::Invalid);
        hint
    }

    #[test]
    fn valid_body_passes_without_normalizations() {
        // Arrange
        let body = json!({"state": {"a": 1}, "questions": {"q": {"type": "noul", "instructions": "Is it?"}}});

        // Act
        let (request, normalized) = normalize_body(body.clone()).unwrap();

        // Assert
        assert_eq!(Value::Object(request), body);
        assert!(normalized.is_empty());
    }

    #[test]
    fn normalizations_are_applied_and_reported() {
        // Arrange
        let body = json!({"state": "s", "questions": {
            "a": {"type": "noul", "instructions": "x", "criteria": {"yes": "y", "no": "n"}},
            "b": {"instructions": "x", "criteria": ["low", "high"]},
            "c": {"type": "noul", "instructions": "x", "criteria": null},
        }});

        // Act
        let (request, normalized) = normalize_body(body).unwrap();

        // Assert
        let q = &request["questions"];
        assert_eq!(q["a"]["criteria"], json!({"true": "y", "false": "n"}));
        assert_eq!(q["b"]["type"], "score");
        assert!(q["c"].get("criteria").is_none());
        assert_eq!(
            normalized,
            [
                "a: noul criteria yes/no rewritten to true/false",
                "b: inferred type score",
                "c: dropped null criteria",
            ]
        );
    }

    #[test]
    fn choice_without_criteria_gets_the_choice_hint() {
        // Arrange / Act
        let hint = body_hint(
            json!({"state": {}, "questions": {"q": {"type": "choice", "instructions": "x"}}}),
        );

        // Assert
        assert!(
            hint.starts_with(r#"choice question requires "criteria" as an object"#),
            "{hint}"
        );
    }

    #[test]
    fn noul_with_non_boolean_criteria_gets_the_noul_hint() {
        // Arrange / Act
        let hint = body_hint(
            json!({"state": {}, "questions": {"q": {"type": "noul", "instructions": "x", "criteria": ["yes", "no"]}}}),
        );

        // Assert
        assert!(
            hint.starts_with(
                "noul criteria must be an object of {true: description, false: description}"
            ),
            "{hint}"
        );
    }

    #[test]
    fn score_with_one_level_gets_the_score_hint() {
        // Arrange / Act
        let hint = body_hint(
            json!({"state": {}, "questions": {"q": {"type": "score", "instructions": "x", "criteria": ["only"]}}}),
        );

        // Assert
        assert!(
            hint.starts_with(
                r#"score question requires "criteria" as an ordered array of 2 to 10"#
            ),
            "{hint}"
        );
    }

    #[test]
    fn shape_mistakes_get_named_fixes() {
        // Arrange
        let cases = [
            (
                json!({"state": {}, "questions": {"type": "noul", "instructions": "x"}}),
                "wrap the question as",
            ),
            (
                json!({"state": {}, "questions": {"q": {"type": "choice", "instructions": "x", "choices": {}}}}),
                r#"use "criteria", not "choices""#,
            ),
            (json!({"state": {}, "questions": "{}"}), "or as an array"),
            (
                json!({"state": {}, "questions": {"q": {"instructions": "x"}}}),
                r#"missing "type""#,
            ),
            (
                json!({"state": {}, "questions": {}, "images": {"a": "a.png"}}),
                "--image <path>",
            ),
            (
                json!({"questions": {"q": {"type": "noul", "instructions": "x"}}}),
                "add \"state\"",
            ),
        ];

        for (body, expected) in cases {
            // Act
            let hint = body_hint(body);

            // Assert
            assert!(hint.contains(expected), "{hint} lacks {expected}");
        }
    }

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

    #[test]
    fn image_limits_hold_per_model() {
        // Arrange
        let five_small = [1u64; 5];
        let one_large = [5 * MIB];

        // Act / Assert
        assert!(check_image_sizes("clef", &five_small).is_err());
        assert!(check_image_sizes("clef-2", &five_small).is_ok());
        assert!(check_image_sizes("clef-flash", &one_large).is_err());
        assert!(check_image_sizes("clef-2", &one_large).is_ok());
        assert!(check_image_sizes("clef-2", &[33u64; 1].repeat(33)).is_err());
        assert!(check_image_sizes("clef-2", &[9 * MIB, 8 * MIB]).is_err());
    }

    #[test]
    fn sniff_mime_accepts_png_jpeg_webp_only() {
        // Arrange
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0];
        let webp = *b"RIFF\0\0\0\0WEBPVP8 ";

        // Act / Assert
        assert_eq!(sniff_mime(&png), Some("image/png"));
        assert_eq!(sniff_mime(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff_mime(&webp), Some("image/webp"));
        assert_eq!(sniff_mime(b"GIF89a"), None);
    }

    #[test]
    fn retry_after_reads_seconds_capped_at_ten_seconds() {
        // Arrange / Act / Assert
        assert_eq!(retry_after(" 3 "), Some(Duration::from_secs(3)));
        assert_eq!(retry_after("120"), Some(RETRY_AFTER_MAX));
    }

    #[test]
    fn retry_after_ignores_http_dates_and_garbage() {
        // Arrange / Act / Assert
        assert_eq!(retry_after("Sat, 19 Dec 2026 12:00:04 GMT"), None);
        assert_eq!(retry_after("soon"), None);
    }

    #[test]
    fn retry_backs_off_and_stops_after_two_retries() {
        // Arrange / Act / Assert
        assert_eq!(retry_delay(None, 0), Some(BACKOFF));
        assert_eq!(retry_delay(None, 1), Some(BACKOFF * 2));
        assert_eq!(
            retry_delay(Some(Duration::from_secs(3)), 0),
            Some(Duration::from_secs(3))
        );
        assert_eq!(retry_delay(Some(Duration::from_secs(1)), RETRIES), None);
    }

    #[test]
    fn quota_codes_fail_fast_and_rate_limits_retry() {
        // Arrange
        let quota = json!({"success": false, "errors": [{"code": 3036, "message": "daily limit"}]});
        let rate = json!({"success": false, "errors": [{"code": 971, "message": "slow down"}]});

        // Act / Assert
        assert!(quota_exhausted(&quota));
        assert!(!quota_exhausted(&rate));
        assert!(!quota_exhausted(&Value::Null));
    }

    #[test]
    fn more_than_64_questions_are_invalid() {
        // Arrange
        let questions: Map<String, Value> = (0..=MAX_QUESTIONS)
            .map(|i| {
                (
                    format!("q{i}"),
                    json!({"type": "noul", "instructions": "x"}),
                )
            })
            .collect();

        // Act
        let hint = body_hint(json!({"state": {}, "questions": questions}));

        // Assert
        assert!(hint.contains("at most 64"), "{hint}");
    }

    #[test]
    fn redact_strips_token_and_account_id() {
        // Arrange
        let creds = Credentials {
            token: "tok-123".into(),
            account_id: "acct-456".into(),
        };
        let text = "POST /accounts/acct-456/ai/run failed: Bearer tok-123 rejected";

        // Act
        let out = redact(text, &creds);

        // Assert
        assert!(!out.contains("tok-123") && !out.contains("acct-456"));
        assert_eq!(out.matches("[redacted]").count(), 2);
    }

    #[test]
    fn envelope_unwraps_result() {
        // Arrange
        let payload = json!({"success": true, "errors": [], "result": {"answers": {"q": {"noul": 0.9}}, "model": "clef-2", "usage": {"t": 1}}});

        // Act
        let out = unwrap_envelope(200, &payload, "clef-2").unwrap();

        // Assert
        assert_eq!(
            out,
            json!({"answers": {"q": {"noul": 0.9}}, "model": "clef-2", "usage": {"t": 1}})
        );
    }

    #[test]
    fn envelope_errors_become_the_fallback_text() {
        // Arrange
        let payload = json!({"success": false, "errors": [{"code": 10000, "message": "Authentication error"}], "result": null});

        // Act
        let err = unwrap_envelope(401, &payload, "clef-2").unwrap_err();

        // Assert
        assert_eq!(err, "Authentication error (HTTP 401)");
    }

    #[test]
    fn validate_spec_collects_every_fault_of_one_question_in_order() {
        // Arrange: the issue's cause-2 question, bad in five ways.
        let spec = json!({
            "type": "choice",
            "question": "Which cache?",
            "context": "single node",
            "options": ["SQLite", "Redis"],
        });

        // Act
        let faults = validate_spec("pick", &spec).unwrap_err();

        // Assert: unknown fields sorted, then instructions, then criteria.
        let fields: Vec<&str> = faults.iter().map(|(f, _)| f.as_str()).collect();
        assert_eq!(
            fields,
            [
                ".context",
                ".options",
                ".question",
                ".instructions",
                ".criteria"
            ]
        );
        let hints: Vec<&str> = faults.iter().map(|(_, h)| h.as_str()).collect();
        assert!(
            hints[0].contains("unrecognized field \"context\""),
            "{hints:?}"
        );
        assert!(
            hints[1].contains("use \"criteria\", not \"options\""),
            "{hints:?}"
        );
        assert!(hints[2].contains("use \"instructions\""), "{hints:?}");
        assert!(
            hints[3].contains("choice question requires \"instructions\""),
            "{hints:?}"
        );
        assert!(
            hints[4].contains("choice question requires \"criteria\""),
            "{hints:?}"
        );
    }

    #[test]
    fn validate_spec_passes_when_every_named_fault_is_fixed() {
        // Arrange
        let spec = json!({
            "type": "choice",
            "instructions": "Which cache?",
            "criteria": {"SQLite": "embedded", "Redis": "in-memory"},
        });

        // Act / Assert
        assert_eq!(validate_spec("pick", &spec), Ok(()));
    }

    #[test]
    fn score_criteria_over_ten_levels_names_the_range() {
        // Arrange
        let spec = json!({
            "type": "score",
            "instructions": "Rate it",
            "criteria": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        });

        // Act
        let faults = validate_spec("rate", &spec).unwrap_err();

        // Assert
        assert!(
            faults.iter().any(|(_, h)| h.contains("2 to 10")),
            "{faults:?}"
        );
    }

    #[test]
    fn token_limit_parses_the_provider_message() {
        // Arrange
        let payload = json!({
            "success": false,
            "errors": [{"code": 0, "message": "Request requires 233432 tokens; the maximum is 65536"}],
        });

        // Act / Assert
        assert_eq!(token_limit(422, &payload), Some((233432, 65536)));
    }

    #[test]
    fn token_limit_ignores_mismatches() {
        // Arrange
        let payload = json!({"errors": [{"message": "Request requires 233432 tokens; the maximum is 65536"}]});
        let garbled =
            json!({"errors": [{"message": "Request requires many tokens; the maximum is some"}]});
        let other_wording = json!({"errors": [{"message": "prompt is too long"}]});

        // Act / Assert: wrong status, non-numeric counts, and other wording are all None.
        assert_eq!(token_limit(400, &payload), None);
        assert_eq!(token_limit(422, &garbled), None);
        assert_eq!(token_limit(422, &other_wording), None);
        assert_eq!(token_limit(422, &Value::Null), None);
    }

    /// Live: needs CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID.
    #[test]
    #[ignore = "live Cloudflare call"]
    fn live_call_returns_answers() {
        // Arrange
        let body = json!({"state": {"n": 4}, "questions": {"even": {"type": "noul", "instructions": "Is n even?"}}});

        // Act
        let out = Clef::new("clef-2").call(&body, None).unwrap();

        // Assert
        assert!(out["answers"]["even"].is_object(), "{out}");
    }
}

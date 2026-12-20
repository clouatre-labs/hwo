// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Clef client: request, retry, redaction (SPEC §5).
//!
//! Body normalizations and hint texts are ported from
//! `decisions-judge-mcp/schema.mjs`; request and retry behavior from
//! `decisions-judge-mcp/providers/clef.mjs`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

use crate::{Code, Outcome, log};

/// Model selectors accepted by Cloudflare; `model` is always sent in the body.
pub const MODELS: [&str; 3] = ["clef", "clef-2", "clef-flash"];
pub const DEFAULT_MODEL: &str = "clef-2";
/// Retries after the first attempt, on 429 and transport errors only.
const RETRIES: u32 = 2;
const BACKOFF: Duration = Duration::from_millis(500);
const RETRY_AFTER_MAX_SECS: u64 = 10;
const MIB: u64 = 1024 * 1024;

const MAP_HINT: &str =
    r#"expected a map of named question specs; use {name: {type: "noul", instructions: "..."}}"#;
const CRITERIA_HINT: &str =
    r#""criteria" must be an object, an array of at least two level descriptions, or null"#;

#[derive(clap::Args)]
#[command(
    after_help = "Images are positional: \"image 1\" is the first --image, \"image 2\" the second. \
clef-2 is sensitive to image order and picks a wrong image when no abstention option exists: \
add a \"none\" option to any choice across images.\n\n\
Example: echo '{\"state\":{\"diff\":\"+1 line\"},\"questions\":{\"is_bug\":{\"type\":\"noul\",\"instructions\":\"Is this a defect?\"}}}' | hwo judge -"
)]
pub struct JudgeArgs {
    /// Body `{state, questions}` as a JSON file, or `-` for stdin (default)
    input: Option<PathBuf>,
    /// Model selector; default `HWO_MODEL`, else clef-2
    #[arg(long, value_parser = MODELS)]
    model: Option<String>,
    /// PNG, JPEG or WebP file; questions refer to "image 1", "image 2" in order
    #[arg(long = "image", value_name = "PATH")]
    images: Vec<PathBuf>,
    /// Request timeout in seconds (default 30, 60 with images)
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u64>,
}

/// Invalid input: exit 2 with the error and the exact fix.
fn invalid(error: impl Into<String>, hint: impl Into<String>) -> Outcome {
    Outcome::Fail {
        code: Code::Invalid,
        error: error.into(),
        hint: hint.into(),
    }
}

/// Model unreachable or credentials missing: `{fallback: true, error}`, exit 3.
fn fallback(error: &str) -> Outcome {
    Outcome::Report(
        Code::Unavailable,
        json!({ "fallback": true, "error": error }),
    )
}

/// `hwo judge`: validate, normalize, load images, then one Clef request.
pub fn judge(args: &JudgeArgs) -> Outcome {
    run(args).unwrap_or_else(|outcome| outcome)
}

fn run(args: &JudgeArgs) -> Result<Outcome, Outcome> {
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
    let images = load_images(&args.images, model)?;
    request.insert("model".into(), json!(model));
    if !images.is_empty() {
        request.insert("images".into(), json!(images));
    }
    let timeout = args
        .timeout
        .unwrap_or(if images.is_empty() { 30 } else { 60 });
    let body = Value::Object(request);
    let result = credentials()
        .ok_or_else(|| {
            "CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID must both be set".to_string()
        })
        .and_then(|creds| call(&creds, model, &body, Duration::from_secs(timeout)));
    // Best effort: a log failure never changes the judge outcome.
    let _ = log::append(json!({
        "stage": "judge",
        "model": model,
        "normalized": normalized,
        "fallback": result.is_err(),
    }));
    Ok(match result {
        Ok(mut result) => {
            result["normalized"] = json!(normalized);
            Outcome::Report(Code::Ok, result)
        }
        Err(error) => fallback(&error),
    })
}

fn read_input(path: Option<&Path>) -> Result<String, String> {
    let mut text = String::new();
    match path {
        None => std::io::stdin().read_to_string(&mut text).map(|_| text),
        Some(p) if p == Path::new("-") => std::io::stdin().read_to_string(&mut text).map(|_| text),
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
pub struct Credentials {
    pub token: String,
    pub account_id: String,
}

/// Both values set and non-empty, else `None` (fallback, not an error).
pub fn credentials() -> Option<Credentials> {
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
    match body.get("state") {
        Some(Value::Object(_) | Value::Array(_) | Value::String(_)) => {}
        _ => {
            return Err(invalid(
                "\"state\" is missing or not an object, array, or string",
                "add \"state\": the application state the questions judge, as a JSON object, array, or string",
            ));
        }
    }
    let Some(Value::Object(questions)) = body.remove("questions") else {
        return Err(invalid(
            "\"questions\" is missing or not an object",
            MAP_HINT,
        ));
    };
    if questions.is_empty() {
        return Err(invalid("\"questions\" is empty", MAP_HINT));
    }
    let mut normalized = Vec::new();
    let mut out = Map::new();
    for (name, spec) in questions {
        let spec = normalize_spec(&name, spec, &mut normalized);
        validate_spec(&name, &spec).map_err(|(field, hint)| {
            invalid(format!("invalid question at questions.{name}{field}"), hint)
        })?;
        out.insert(name, spec);
    }
    body.insert("questions".into(), Value::Object(out));
    Ok((body, normalized))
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
    let keys = match spec.get("criteria") {
        Some(Value::Object(c)) if c.values().all(Value::is_string) => {
            let mut keys: Vec<&str> = c.keys().map(String::as_str).collect();
            keys.sort_unstable();
            Some(keys.join(","))
        }
        _ => None,
    };
    let yes_no = keys.as_deref() == Some("no,yes");
    let typ = spec.get("type").cloned();
    if typ.is_none() {
        let inferred = match spec.get("criteria") {
            Some(Value::Array(a)) if a.len() >= 2 => Some("score"),
            _ if keys.as_deref() == Some("false,true") || yes_no => Some("noul"),
            Some(Value::Object(_)) => Some("choice"),
            _ => None,
        };
        if let Some(t) = inferred {
            spec.insert("type".into(), json!(t));
            normalized.push(format!("{name}: inferred type {t}"));
        }
    }
    let is_noul = spec.get("type") == Some(&json!("noul"));
    if yes_no
        && is_noul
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

/// Port of the zod spec and `specRefinements`: `Err((field path, hint))`.
fn validate_spec(name: &str, spec: &Value) -> Result<(), (String, String)> {
    let fail = |field: &str, hint: &str| Err((field.to_string(), hint.to_string()));
    let Value::Object(spec) = spec else {
        if matches!(name, "type" | "instructions" | "criteria") {
            return fail(
                "",
                r#"expected a map of named question specs; wrap the question as {name: {type: "noul", instructions: "..."}}"#,
            );
        }
        return fail("", MAP_HINT);
    };
    if let Some(key) = spec
        .keys()
        .find(|k| !matches!(k.as_str(), "type" | "instructions" | "criteria"))
    {
        let hint = if key == "choice" || key == "choices" {
            format!(r#"use "criteria", not "{key}""#)
        } else {
            format!(r#"unrecognized field "{key}"; use "type", "instructions", "criteria""#)
        };
        return Err((format!(".{key}"), hint));
    }
    let criteria = spec.get("criteria");
    if !matches!(criteria, None | Some(Value::Object(_) | Value::Array(_))) {
        return fail(".criteria", CRITERIA_HINT);
    }
    if let Some(Value::Object(c)) = criteria
        && c.len() > 255
    {
        return fail(
            ".criteria",
            "choice criteria supports at most 255 options; reduce options or split into multiple choice questions",
        );
    }
    if let Some(Value::Array(a)) = criteria
        && a.len() > 10
    {
        return fail(
            ".criteria",
            "score criteria supports at most 10 levels; reduce levels or split into multiple score questions",
        );
    }
    let typ = match spec.get("type") {
        None if matches!(criteria, Some(Value::Array(_))) => {
            return fail(".criteria", CRITERIA_HINT);
        }
        None => return fail(".type", r#"missing "type" (noul|choice|score)"#),
        Some(Value::String(t)) if matches!(t.as_str(), "noul" | "choice" | "score") => t.as_str(),
        Some(_) => return fail(".type", r#""type" must be "noul", "choice" or "score""#),
    };
    match spec.get("instructions") {
        Some(Value::String(s)) if !s.is_empty() => {}
        Some(Value::Object(_) | Value::Array(_)) => {}
        None | Some(Value::Null) => {
            return Err((
                ".instructions".into(),
                format!(
                    r#"{typ} question requires "instructions"; add instructions text naming the question"#
                ),
            ));
        }
        Some(_) => {
            return fail(
                ".instructions",
                r#""instructions" must be a string or JSON structure naming the question"#,
            );
        }
    }
    match (typ, criteria) {
        ("choice", Some(Value::Object(c))) if c.len() < 2 => fail(
            ".criteria",
            "choice criteria requires at least 2 options; add more options to the criteria map",
        ),
        ("choice", Some(Value::Object(_))) => Ok(()),
        ("choice", _) => fail(
            ".criteria",
            r#"choice question requires "criteria" as an object of {option: description}; add criteria mapping each option name to a description"#,
        ),
        ("score", Some(Value::Array(a))) if a.len() >= 2 => Ok(()),
        ("score", _) => fail(
            ".criteria",
            r#"score question requires "criteria" as an ordered array of at least two level descriptions; add criteria like ["low", "high"]"#,
        ),
        (_, None) => Ok(()),
        (_, Some(Value::Object(c)))
            if c.len() == 2
                && c.get("true").is_some_and(Value::is_string)
                && c.get("false").is_some_and(Value::is_string) =>
        {
            Ok(())
        }
        _ => fail(
            ".criteria",
            "noul criteria must be an object of {true: description, false: description} (what yes and no mean); other shapes get HTTP 422 from the clef provider",
        ),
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
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

/// Check image file sizes against the model's limits.
fn check_image_sizes(model: &str, sizes: &[u64]) -> Result<(), Outcome> {
    let (max, per_image, total) = image_limits(model);
    if sizes.len() > max {
        return Err(invalid(
            format!(
                "{model} accepts at most {max} images per request; got {}",
                sizes.len()
            ),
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
pub fn load_images(paths: &[PathBuf], model: &str) -> Result<Vec<String>, Outcome> {
    let mut sizes = Vec::with_capacity(paths.len());
    for path in paths {
        let meta = std::fs::metadata(path).map_err(|e| {
            invalid(
                format!("cannot read image {}: {e}", path.display()),
                "pass an existing local PNG, JPEG or WebP file with --image <path>",
            )
        })?;
        sizes.push(meta.len());
    }
    check_image_sizes(model, &sizes)?;
    paths
        .iter()
        .map(|path| {
            let bytes = std::fs::read(path).map_err(|e| {
                invalid(
                    format!("cannot read image {}: {e}", path.display()),
                    "pass an existing local PNG, JPEG or WebP file with --image <path>",
                )
            })?;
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

/// Retry policy: delay before the next attempt, or `None` to stop.
/// `status` is `None` for a transport error; only 429 and transport errors
/// retry, 429 honoring `Retry-After` seconds capped at 10 s.
fn retry_delay(status: Option<u16>, retry_after: Option<&str>, attempt: u32) -> Option<Duration> {
    if attempt >= RETRIES {
        return None;
    }
    let backoff = BACKOFF * (attempt + 1);
    match status {
        None => Some(backoff),
        Some(429) => Some(
            retry_after
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map_or(backoff, |s| {
                    Duration::from_secs(s.min(RETRY_AFTER_MAX_SECS))
                }),
        ),
        Some(_) => None,
    }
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

/// One Clef request with retries; the error string is redacted.
pub fn call(
    creds: &Credentials,
    model: &str,
    body: &Value,
    timeout: Duration,
) -> Result<Value, String> {
    let url = format!(
        "https://api.cloudflare.com/client/v4/accounts/{}/ai/run/@cf/cloudflare/{model}",
        creds.account_id
    );
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut attempt = 0;
    loop {
        let sent = agent
            .post(&url)
            .header("Authorization", &format!("Bearer {}", creds.token))
            .send_json(body);
        let delay = match sent {
            Err(ureq::Error::Timeout(t)) => return Err(redact(&format!("timeout: {t}"), creds)),
            Err(e) => match retry_delay(None, None, attempt) {
                Some(delay) => delay,
                None => return Err(redact(&e.to_string(), creds)),
            },
            Ok(mut response) => {
                let status = response.status().as_u16();
                let retry_after = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let payload: Value = response.body_mut().read_json().unwrap_or(Value::Null);
                match (
                    status,
                    retry_delay(Some(status), retry_after.as_deref(), attempt),
                ) {
                    (429, Some(delay)) => delay,
                    _ => {
                        return unwrap_envelope(status, &payload, model)
                            .map_err(|e| redact(&e, creds));
                    }
                }
            }
        };
        std::thread::sleep(delay);
        attempt += 1;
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
                r#"score question requires "criteria" as an ordered array of at least two"#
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
            (
                json!({"state": {}, "questions": "{}"}),
                "expected a map of named question specs",
            ),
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
    fn retry_honors_retry_after_on_429_capped_at_ten_seconds() {
        // Arrange / Act / Assert
        assert_eq!(
            retry_delay(Some(429), Some("3"), 0),
            Some(Duration::from_secs(3))
        );
        assert_eq!(
            retry_delay(Some(429), Some("120"), 1),
            Some(Duration::from_secs(10))
        );
        assert_eq!(retry_delay(Some(429), None, 0), Some(BACKOFF));
        assert_eq!(retry_delay(None, None, 1), Some(BACKOFF * 2));
    }

    #[test]
    fn retry_stops_on_auth_errors_and_after_two_retries() {
        // Arrange / Act / Assert
        assert_eq!(retry_delay(Some(401), None, 0), None);
        assert_eq!(retry_delay(Some(403), Some("1"), 0), None);
        assert_eq!(retry_delay(Some(429), Some("1"), RETRIES), None);
        assert_eq!(retry_delay(None, None, RETRIES), None);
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

    /// Live: needs CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID.
    #[test]
    #[ignore = "live Cloudflare call"]
    fn live_call_returns_answers() {
        // Arrange
        let creds = credentials().expect("credentials");
        let body = json!({"model": "clef-2", "state": {"n": 4}, "questions": {"even": {"type": "noul", "instructions": "Is n even?"}}});

        // Act
        let out = call(&creds, "clef-2", &body, Duration::from_secs(30)).unwrap();

        // Assert
        assert!(out["answers"]["even"].is_object(), "{out}");
    }
}

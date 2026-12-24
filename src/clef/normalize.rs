// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Judge body normalization: `{state, questions}` envelope checks, array
//! questions to map, and per-question spec normalization (SPEC §5).

use serde_json::{Map, Value, json};

use super::validate::validate_spec;
use super::{MAX_QUESTIONS, Outcome, invalid};

pub(super) const MAP_HINT: &str =
    r#"expected a map of named question specs; use {name: {type: "noul", instructions: "..."}}"#;

/// Validate `{state, questions}` and apply the decisions-judge shape
/// normalizations; returns the request object and the applied ones.
pub(super) fn normalize_body(body: Value) -> Result<(Map<String, Value>, Vec<String>), Outcome> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clef::{Code, hint_of};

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
}

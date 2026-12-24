// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Question spec validation: the zod port collecting every fault of one
//! question as `(field path, hint)` pairs (SPEC §5).

use serde_json::{Map, Value};

const CRITERIA_HINT: &str =
    r#""criteria" must be an object, an array of at least two level descriptions, or null"#;

use super::normalize::MAP_HINT;

/// Port of the zod spec and `specRefinements`: collects every fault of one
/// question as `(field path, hint)` pairs; `Err(vec![])` is never returned.
pub(super) fn validate_spec(name: &str, spec: &Value) -> Result<(), Vec<(String, String)>> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
}

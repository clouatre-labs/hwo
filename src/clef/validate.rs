// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Question checks for the faults the Clef API reports with a misleading
//! message; the API validates everything else (SPEC §5).

use serde_json::Value;

/// Every such fault of one question, each as `<field path>: <problem>`.
pub(super) fn validate_spec(name: &str, spec: &Value) -> Vec<String> {
    let Value::Object(spec) = spec else {
        return vec![format!("questions.{name}: must be an object")];
    };
    let mut faults = Vec::new();
    let mut fault = |text: &str| faults.push(format!("questions.{name}.{text}"));
    let typ = spec.get("type").and_then(Value::as_str);
    if !matches!(typ, Some("noul" | "choice" | "score")) {
        fault(r#"type: must be "noul", "choice" or "score""#);
    }
    if spec.get("instructions").is_none_or(Value::is_null) {
        fault("instructions: missing");
    }
    match (typ, spec.get("criteria")) {
        (Some("choice"), Some(Value::Object(c))) if !c.is_empty() => {}
        (Some("choice"), _) => fault("criteria: must be an object of {option: description}"),
        (Some("score"), Some(Value::Array(_))) => {}
        (Some("score"), _) => fault("criteria: must be an array of level descriptions"),
        _ => {}
    }
    faults
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validate_spec_names_every_fault_the_api_misreports_and_no_other() {
        // Arrange: (question, field paths at fault)
        let cases: [(Value, &[&str]); 8] = [
            (json!("Is it?"), &["questions.q"]),
            (
                json!({"type": "rank", "instructions": null}),
                &["questions.q.type", "questions.q.instructions"],
            ),
            (
                json!({"type": "choice", "options": ["a", "b"]}),
                &["questions.q.instructions", "questions.q.criteria"],
            ),
            (
                json!({"type": "choice", "instructions": "x", "criteria": ["a", "b"]}),
                &["questions.q.criteria"],
            ),
            (
                json!({"type": "choice", "instructions": "x", "criteria": {}}),
                &["questions.q.criteria"],
            ),
            (
                json!({"type": "score", "instructions": "x", "criteria": "high"}),
                &["questions.q.criteria"],
            ),
            (
                json!({"type": "choice", "instructions": "x", "criteria": {"a": "only"}}),
                &[],
            ),
            (
                json!({"type": "score", "instructions": "x", "criteria": ["only"]}),
                &[],
            ),
        ];

        for (spec, expected) in cases {
            // Act
            let faults = validate_spec("q", &spec);

            // Assert
            let paths: Vec<&str> = (faults.iter())
                .map(|f| f.split_once(": ").unwrap().0)
                .collect();
            assert_eq!(paths, expected, "{spec}");
        }
    }
}

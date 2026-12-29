// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Stage JSON Schemas and body validation.

use schemars::schema_for;
use serde_json::{Value, json};

use super::{Stage, types};

/// Plan keys required when `complexity` is `full`.
const PLAN_FULL_KEYS: [&str; 11] = [
    "files",
    "visual",
    "steps",
    "implementation_constraints",
    "test_strategy",
    "risks",
    "external_facts",
    "tooling",
    "line_budget",
    "commit_message",
    "recommended_approach",
];

/// JSON Schema (2020-12) for a stage, from the same types `validate` deserializes into.
pub(super) fn schema(stage: Stage) -> Value {
    let mut schema = match stage {
        Stage::Progress => schema_for!(types::Progress),
        Stage::Scout => schema_for!(types::Scout),
        Stage::Guard => schema_for!(types::Guard),
        Stage::Build => schema_for!(types::Build),
        Stage::Check => schema_for!(types::Validation),
        Stage::Plan => schema_for!(types::Plan),
    }
    .to_value();
    strip(&mut schema);
    if stage == Stage::Plan {
        // The simple tier writes the first four fields; full requires the rest.
        schema["required"] = json!(["session_id", "worktree", "branch", "overview"]);
        schema["if"] = json!({
            "properties": {"complexity": {"const": "full"}},
            "required": ["complexity"],
        });
        schema["then"] = json!({ "required": PLAN_FULL_KEYS });
    }
    if stage == Stage::Check {
        // A fail must carry actionable retry instructions; a pass may omit them.
        schema["if"] = json!({
            "properties": {"verdict": {"const": "fail"}},
            "required": ["verdict"],
        });
        schema["then"] = json!({
            "required": ["retry_instructions"],
            "properties": {"retry_instructions": {"type": "string", "minLength": 1}},
        });
    }
    schema
}

/// Drops keys delegates do not need (`title`, `format`, `items: true`,
/// `additionalProperties: true`, `default` added by the Plan full-tier
/// fields' `#[serde(default)]`), so delegates read fewer tokens.
fn strip(schema: &mut Value) {
    if let Some(map) = schema.as_object_mut() {
        map.retain(|k, v| !(k == "title" || k == "format" || k == "default" || *v == true));
        map.values_mut().for_each(strip);
    }
}

/// Validate a handoff body, which must be a JSON object, by checking it for wrong
/// JSON types against the stage's schema, then deserializing it into the stage's
/// type; fails with the failing field as a `(path, reason)` pair, plus (for `plan`)
/// every `PLAN_FULL_KEYS` entry still missing in the full tier, and (for a `fail`
/// check) a blank `retry_instructions`.
pub(super) fn validate(stage: Stage, value: &Value) -> Result<(), Vec<(String, String)>> {
    // serde reads a struct from a sequence, so objects are checked first.
    if !value.is_object() {
        return Err(vec![("top level".to_string(), NOT_OBJECT.to_string())]);
    }
    let mut errors: Vec<(String, String)> = mistyped(&schema(stage), value)
        .or_else(|| deserialize_stage(stage, value).err())
        .into_iter()
        .collect();
    if stage == Stage::Plan {
        errors.extend(missing_plan_keys(value));
    }
    if stage == Stage::Check {
        errors.extend(missing_retry_instructions(value));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

const NOT_OBJECT: &str = "expected a JSON object";

/// The first value that is not the object or string its schema declares: serde also
/// reads a struct from an array and a unit variant from `{"variant": null}`.
fn mistyped(root: &Value, value: &Value) -> Option<(String, String)> {
    fn walk(root: &Value, s: &Value, v: &Value, path: String) -> Option<(String, String)> {
        let s = match s["$ref"].as_str() {
            Some(r) => root.pointer(r.trim_start_matches('#'))?,
            None => s,
        };
        if let Some(props) = s["properties"].as_object() {
            let Some(v) = v.as_object() else {
                return Some((path, NOT_OBJECT.to_string()));
            };
            let dot = if path.is_empty() { "" } else { "." };
            return props
                .iter()
                .find_map(|(k, s)| walk(root, s, v.get(k)?, format!("{path}{dot}{k}")));
        }
        if (s["enum"].is_array() || s["oneOf"].is_array()) && !v.is_string() {
            return Some((path, "expected a string".to_string()));
        }
        let items = s.get("items")?;
        v.as_array()?
            .iter()
            .enumerate()
            .find_map(|(i, v)| walk(root, items, v, format!("{path}[{i}]")))
    }
    walk(root, root, value, String::new())
}

/// Deserialize `value` into `stage`'s type, discarding it: only the first failing
/// field (by path) is reported, since deserialization stops there.
fn deserialize_stage(stage: Stage, value: &Value) -> Result<(), (String, String)> {
    macro_rules! check {
        ($t:ty) => {
            serde_path_to_error::deserialize::<_, $t>(value.clone())
                .map(drop)
                .map_err(path_error)
        };
    }
    match stage {
        Stage::Progress => check!(types::Progress),
        Stage::Scout => check!(types::Scout),
        Stage::Guard => check!(types::Guard),
        Stage::Plan => check!(types::Plan),
        Stage::Build => check!(types::Build),
        Stage::Check => check!(types::Validation),
    }
}

/// `(path, reason)` from a `serde_path_to_error` failure: a "missing field `x`"
/// becomes `<parent>.x: missing` (the library's path stops at the containing
/// object); every other message is serde's own, as `<path>: <message>`. An empty
/// path (the body itself, or the containing object at the root) reads as
/// `top level` only when there is no field name to append.
fn path_error(err: serde_path_to_error::Error<serde_json::Error>) -> (String, String) {
    let path = err.path().to_string();
    let parent = if path == "." { String::new() } else { path };
    let message = err.inner().to_string();
    if let Some(field) = message
        .strip_prefix("missing field `")
        .and_then(|rest| rest.strip_suffix('`'))
    {
        let full = if parent.is_empty() {
            field.to_string()
        } else {
            format!("{parent}.{field}")
        };
        return (full, "missing".to_string());
    }
    let full = if parent.is_empty() {
        "top level".to_string()
    } else {
        parent
    };
    (full, message)
}

/// Every `PLAN_FULL_KEYS` entry absent from `value`, when `complexity` is `full`;
/// empty for the simple tier.
fn missing_plan_keys(value: &Value) -> Vec<(String, String)> {
    if value.get("complexity").and_then(Value::as_str) != Some("full") {
        return Vec::new();
    }
    PLAN_FULL_KEYS
        .iter()
        .filter(|key| value.get(**key).is_none())
        .map(|key| (key.to_string(), "missing".to_string()))
        .collect()
}

/// `retry_instructions` when a `fail` body leaves it absent, null or blank; empty
/// otherwise (a non-string value is already a deserialize error).
fn missing_retry_instructions(value: &Value) -> Vec<(String, String)> {
    let failed = value.get("verdict").and_then(Value::as_str) == Some("fail");
    let populated = value
        .get("retry_instructions")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    (failed && !populated)
        .then(|| ("retry_instructions".to_string(), "missing".to_string()))
        .into_iter()
        .collect()
}

/// `path: reason` for each failing field, joined by `; `: the stderr error text.
pub(super) fn join_errors(errors: &[(String, String)]) -> String {
    errors
        .iter()
        .map(|(path, reason)| format!("{path}: {reason}"))
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::ValueEnum;

    /// Smallest body each stage accepts; the plan has no `complexity` (simple).
    fn minimal(stage: Stage) -> Value {
        match stage {
            Stage::Progress => json!({
                "session_id": "1", "phases": {"SETUP": "done", "RESEARCH": "skipped"},
                "next_step": "plan", "relay_count": 0, "relay_ready": false
            }),
            Stage::Scout => json!({
                "recommendation": "a", "conventions": [], "file_structure_summary": "s",
                "premise": {
                    "need": {"verdict": "sound", "outcome": "o", "evidence": ["a.rs:1"], "consumer": "c"},
                    "now": {"verdict": "ready", "preconditions": []}
                },
                "existing_coverage": []
            }),
            Stage::Guard => json!({
                "recommendation": "a", "risk_analysis": [], "warnings": [],
                "issue_risk": {"outcome_alternative": "none found"},
                "implementation_constraints": [], "guard_test_gaps": []
            }),
            Stage::Plan => {
                json!({"session_id": "1", "worktree": "/w", "branch": "b", "overview": "o"})
            }
            Stage::Build => json!({"summary": "done", "files_changed": ["a.rs"],
                "test_results": {"passed": 1, "failed": 0, "skipped": 0}, "x": {"y": null}}),
            Stage::Check => json!({"verdict": "pass", "notes": "n", "issues": [], "pr_url": null}),
        }
    }

    #[test]
    fn every_stage_accepts_its_minimal_body_unchanged() {
        for stage in Stage::value_variants() {
            // Arrange
            let input = minimal(*stage);

            // Act
            let out = validate(*stage, &input);

            // Assert
            assert_eq!(out, Ok(()), "{}", stage.name());
        }
    }

    /// A stage, how to break its minimal body, and the error's expected start.
    type BrokenCase = (Stage, fn(&mut Value), &'static str);

    #[test]
    fn every_stage_names_the_failing_field_path() {
        // Arrange
        let cases: [BrokenCase; 6] = [
            (
                Stage::Progress,
                |v| v["phases"]["SHIP"] = json!("done"),
                "phases.SHIP: unknown field `SHIP`",
            ),
            (
                Stage::Scout,
                |v| v["premise"]["need"] = json!({"verdict": "sound"}),
                "premise.need.outcome: missing",
            ),
            (
                Stage::Guard,
                |v| v["issue_risk"] = json!({}),
                "issue_risk.outcome_alternative: missing",
            ),
            (
                Stage::Plan,
                |v| v["complexity"] = json!("medium"),
                "complexity: unknown variant `medium`",
            ),
            (
                Stage::Build,
                |v| v["summary"] = json!(3),
                "summary: invalid type: integer `3`, expected a string",
            ),
            (
                Stage::Check,
                |v| v["verdict"] = json!("PASS"),
                "verdict: unknown variant `PASS`",
            ),
        ];
        for (stage, break_it, expected) in cases {
            let mut input = minimal(stage);
            break_it(&mut input);

            // Act
            let err = join_errors(&validate(stage, &input).unwrap_err());

            // Assert
            assert!(err.starts_with(expected), "{}: {err}", stage.name());
        }
    }

    #[test]
    fn only_the_first_of_several_broken_fields_is_reported() {
        // Arrange
        let mut input = minimal(Stage::Scout);
        input["conventions"] = json!("x");
        input["premise"]["need"]["evidence"] = json!("a.rs:1");
        input["premise"].as_object_mut().unwrap().remove("now");

        // Act
        let err = join_errors(&validate(Stage::Scout, &input).unwrap_err());

        // Assert: `conventions` sorts first among the broken fields; deserializing
        // stops there, so `premise.now` and `premise.need.evidence` never surface.
        assert_eq!(
            err,
            "conventions: invalid type: string \"x\", expected a sequence"
        );
    }

    #[test]
    fn full_plan_lists_every_missing_full_key() {
        // Arrange
        let mut input = minimal(Stage::Plan);
        input["complexity"] = json!("full");
        input["steps"] = json!([{"do": "x"}]);

        // Act
        let err = join_errors(&validate(Stage::Plan, &input).unwrap_err());

        // Assert
        assert!(
            err.starts_with("steps[0]: invalid type: map, expected a string"),
            "{err}"
        );
        for key in PLAN_FULL_KEYS.iter().filter(|k| **k != "steps") {
            assert!(err.contains(&format!("{key}: missing")), "{key}: {err}");
        }
    }

    #[test]
    fn full_plan_with_every_full_key_passes() {
        // Arrange
        let mut input = minimal(Stage::Plan);
        input["complexity"] = json!("full");
        for key in PLAN_FULL_KEYS {
            input[key] = match key {
                "test_strategy" | "tooling" => json!({}),
                "line_budget" => json!({ "total_max": 500, "test_ratio_max": 1.5 }),
                "commit_message" | "recommended_approach" => json!("s"),
                _ => json!([]),
            };
        }

        // Act
        let out = validate(Stage::Plan, &input);

        // Assert
        assert_eq!(out, Ok(()));
    }

    #[test]
    fn check_verdict_accepts_only_its_three_strings() {
        // Arrange
        let mut input = minimal(Stage::Check);
        input["retry_instructions"] = json!("redo the failed check");

        // Act / Assert
        for verdict in ["pass", "pass_with_notes", "fail"] {
            input["verdict"] = json!(verdict);
            assert_eq!(validate(Stage::Check, &input), Ok(()), "{verdict}");
        }

        // Arrange: the externally tagged form of a unit variant.
        input["verdict"] = json!({"fail": null});

        // Act
        let err = join_errors(&validate(Stage::Check, &input).unwrap_err());

        // Assert
        assert_eq!(err, "verdict: expected a string");
    }

    #[test]
    fn a_wrong_json_type_at_any_depth_names_its_field() {
        // Arrange
        let cases: [BrokenCase; 6] = [
            (
                Stage::Scout,
                |v| v["premise"]["now"] = json!(["ready", []]),
                "premise.now: expected a JSON object",
            ),
            (
                Stage::Build,
                |v| v["test_results"] = json!([1, 0, 0]),
                "test_results: expected a JSON object",
            ),
            (
                Stage::Plan,
                |v| v["line_budget"] = json!([5]),
                "line_budget: expected a JSON object",
            ),
            (
                Stage::Plan,
                |v| v["complexity"] = json!({"full": null}),
                "complexity: expected a string",
            ),
            (
                Stage::Progress,
                |v| v["phases"]["SETUP"] = json!({"done": null}),
                "phases.SETUP: expected a string",
            ),
            (
                Stage::Guard,
                |v| {
                    v["guard_test_gaps"] = json!([
                        {"function": "f", "predicate": "p", "tag": {"edge_case": null}}
                    ]);
                },
                "guard_test_gaps[0].tag: expected a string",
            ),
        ];
        for (stage, break_it, expected) in cases {
            let mut input = minimal(stage);
            break_it(&mut input);

            // Act
            let err = join_errors(&validate(stage, &input).unwrap_err());

            // Assert
            assert_eq!(err, expected, "{}", stage.name());
        }
    }

    #[test]
    fn non_object_body_is_invalid() {
        for (stage, body) in [
            (Stage::Progress, json!(1)),
            (Stage::Build, json!(["1", "summary", ["f"], [1, 0, 0]])),
        ] {
            // Act
            let err = join_errors(&validate(stage, &body).unwrap_err());

            // Assert
            assert_eq!(err, "top level: expected a JSON object");
        }
    }

    #[test]
    fn a_bad_external_fact_names_its_entry() {
        // Arrange
        let cases = [
            (
                json!({"kind": "api", "value": "", "source": "issue"}),
                "external_facts[0].value: empty string",
            ),
            (
                json!({"kind": "api", "value": "x", "source": "docs"}),
                "external_facts[0].source: unknown variant `docs`",
            ),
            (
                json!({"kind": "api", "value": "x", "source": {"issue": null}}),
                "external_facts[0].source: expected a string",
            ),
            (json!("str"), "external_facts[0]: expected a JSON object"),
            (
                json!(["api", "x", "issue"]),
                "external_facts[0]: expected a JSON object",
            ),
        ];
        for (fact, expected) in cases {
            let mut input = minimal(Stage::Plan);
            input["external_facts"] = json!([fact]);

            // Act
            let err = join_errors(&validate(Stage::Plan, &input).unwrap_err());

            // Assert
            assert!(err.starts_with(expected), "{fact}: {err}");
        }
    }

    #[test]
    fn a_fact_of_any_kind_with_undeclared_fields_passes() {
        // Arrange
        let mut input = minimal(Stage::Plan);
        input["external_facts"] =
            json!([{"kind": "anything", "value": "x", "source": "grounded", "extra": 1}]);

        // Act
        let out = validate(Stage::Plan, &input);

        // Assert
        assert_eq!(out, Ok(()));
    }

    #[test]
    fn a_non_object_fact_keeps_the_missing_full_keys() {
        // Arrange
        let mut input = minimal(Stage::Plan);
        input["complexity"] = json!("full");
        input["external_facts"] = json!(["str"]);

        // Act
        let err = join_errors(&validate(Stage::Plan, &input).unwrap_err());

        // Assert
        assert!(err.starts_with("external_facts[0]: "), "{err}");
        for key in PLAN_FULL_KEYS.iter().filter(|k| **k != "external_facts") {
            assert!(err.contains(&format!("{key}: missing")), "{key}: {err}");
        }
    }

    /// A stage, how to drop one of its consumer-read required fields, and the
    /// error's expected start.
    type MissingCase = (Stage, fn(&mut Value), &'static str);

    #[test]
    fn missing_consumer_read_fields_name_themselves() {
        // Arrange: a `fail` check body without `retry_instructions`.
        let drop: [MissingCase; 4] = [
            (
                Stage::Scout,
                |v: &mut Value| {
                    v.as_object_mut().unwrap().remove("existing_coverage");
                },
                "existing_coverage: missing",
            ),
            (
                Stage::Guard,
                |v: &mut Value| {
                    v.as_object_mut()
                        .unwrap()
                        .remove("implementation_constraints");
                },
                "implementation_constraints: missing",
            ),
            (
                Stage::Guard,
                |v: &mut Value| {
                    v.as_object_mut().unwrap().remove("guard_test_gaps");
                },
                "guard_test_gaps: missing",
            ),
            (
                Stage::Check,
                |v: &mut Value| {
                    v["verdict"] = json!("fail");
                },
                "retry_instructions: missing",
            ),
        ];
        for (stage, break_it, expected) in drop {
            let mut input = minimal(stage);
            break_it(&mut input);

            // Act
            let err = join_errors(&validate(stage, &input).unwrap_err());

            // Assert
            assert!(err.starts_with(expected), "{}: {err}", stage.name());
        }
    }

    #[test]
    fn a_fail_check_requires_a_non_empty_retry_instruction() {
        // Arrange: the minimal check body passes (verdict `pass`, no retry_instructions).
        let input = minimal(Stage::Check);

        // Act / Assert
        assert_eq!(validate(Stage::Check, &input), Ok(()));

        // Arrange: the same body with verdict `fail` and the field absent, null, blank.
        let mut fail = minimal(Stage::Check);
        fail["verdict"] = json!("fail");
        let mut blank = fail.clone();
        blank["retry_instructions"] = json!(null);
        let mut whitespace = fail.clone();
        whitespace["retry_instructions"] = json!("   ");

        // Act / Assert: each names the field.
        for body in [&fail, &blank, &whitespace] {
            let err = join_errors(&validate(Stage::Check, body).unwrap_err());
            assert!(err.starts_with("retry_instructions: missing"), "{err}");
        }

        // Arrange: an actionable instruction.
        let mut actionable = fail;
        actionable["retry_instructions"] = json!("add the missing regression test");

        // Act / Assert
        assert_eq!(validate(Stage::Check, &actionable), Ok(()));
    }

    #[test]
    fn optional_consumer_fields_accept_their_documented_shapes() {
        // Arrange: each stage's minimal body plus every optional field filled in.
        let mut scout = minimal(Stage::Scout);
        scout["session_id"] = json!("1798126580");
        scout["relevant_files"] = json!([{"path": "a.rs", "line_range": "1-2", "role": "r"}]);
        scout["patterns"] = json!(["helpers nested in generators"]);
        scout["approaches"] = json!([{
            "name": "n", "description": "d", "pros": [], "cons": [],
            "complexity": "low", "files_touched": []
        }]);

        let mut guard = minimal(Stage::Guard);
        guard["session_id"] = json!("1798126580");
        guard["scout_verification"] = json!([{"check": "c", "result": "r"}]);
        guard["risk_analysis"] = json!([{
            "approach_name": "a", "risk_level": "low", "breaking_changes": "none",
            "blast_radius": "one module", "dependency_risk": "none", "test_gaps": [],
            "rollback_difficulty": "easy", "edge_cases": []
        }]);
        guard["safety_ranking"] = json!("1");
        guard["issue_risk"]["evidence"] = json!(["a.rs:1"]);
        guard["implementation_constraints"] = json!(["keep the helper pure"]);
        guard["guard_test_gaps"] = json!([{
            "function": "f", "predicate": "p", "tag": "edge_case"
        }]);

        let mut build = minimal(Stage::Build);
        build["session_id"] = json!("1798126580");

        let mut check = minimal(Stage::Check);
        check["session_id"] = json!("1798126580");
        check["timestamp"] = json!("2026-12-26T10:00:00Z");
        check["branch"] = json!("feat/x");
        check["plan_requirements"] = json!(["regression test"]);
        check["checks"] = json!([{"name": "tests", "status": "pass", "notes": "n"}]);
        check["constraints_verified"] = json!([{"constraint": "c", "status": "ok", "notes": "n"}]);
        check["security_summary"] = json!({"critical": 0, "high": 0, "medium": 0, "low": 0});
        check["security_findings"] = json!([{
            "severity": "low", "pattern_id": "p", "description": "d",
            "file_path": "a.rs", "line_number": 1
        }]);
        check["line_count"] = json!({
            "code_lines": 1, "test_lines": 2, "total_lines": 3,
            "budget_total_max": 50, "test_ratio": 0.5, "budget_test_ratio_max": 0.4,
            "status": "ok"
        });
        check["retry_instructions"] = json!(null);

        let cases = [
            (Stage::Scout, scout),
            (Stage::Guard, guard),
            (Stage::Build, build),
            (Stage::Check, check),
        ];

        // Act / Assert
        for (stage, body) in cases {
            assert_eq!(validate(stage, &body), Ok(()), "{}", stage.name());
        }
    }

    #[test]
    fn check_schema_requires_retry_instructions_on_fail() {
        // Arrange / Act
        let check = schema(Stage::Check);

        // Assert
        assert_eq!(check["if"]["properties"]["verdict"]["const"], json!("fail"));
        assert_eq!(check["if"]["required"], json!(["verdict"]));
        assert_eq!(check["then"]["required"], json!(["retry_instructions"]));
        assert_eq!(
            check["then"]["properties"]["retry_instructions"],
            json!({"type": "string", "minLength": 1})
        );
        assert!(
            !check["required"]
                .as_array()
                .unwrap()
                .contains(&json!("retry_instructions"))
        );
    }

    #[test]
    fn schema_lists_the_consumer_read_fields() {
        // Arrange
        let cases = [
            (
                Stage::Scout,
                &[
                    "session_id",
                    "relevant_files",
                    "patterns",
                    "approaches",
                    "existing_coverage",
                ][..],
            ),
            (
                Stage::Guard,
                &[
                    "session_id",
                    "scout_verification",
                    "safety_ranking",
                    "implementation_constraints",
                    "guard_test_gaps",
                ][..],
            ),
            (Stage::Build, &["session_id"][..]),
            (
                Stage::Check,
                &[
                    "session_id",
                    "timestamp",
                    "branch",
                    "plan_requirements",
                    "checks",
                    "constraints_verified",
                    "security_summary",
                    "security_findings",
                    "line_count",
                    "retry_instructions",
                ][..],
            ),
        ];

        // Act / Assert
        for (stage, fields) in cases {
            let schema = schema(stage);
            for field in fields {
                assert!(
                    schema["properties"].get(field).is_some(),
                    "{}: {field}",
                    stage.name()
                );
            }
        }
        assert!(
            schema(Stage::Guard)["$defs"]["IssueRisk"]["properties"]["evidence"].is_object(),
            "issue_risk.evidence described"
        );
    }

    #[test]
    fn every_schema_field_has_a_plain_description() {
        for stage in Stage::value_variants() {
            // Arrange
            let schema = schema(*stage);
            let defs = schema["$defs"]
                .as_object()
                .into_iter()
                .flat_map(|d| d.values());

            // Act
            let fields: Vec<&Value> = std::iter::once(&schema)
                .chain(defs)
                .filter_map(|s| s["properties"].as_object())
                .flat_map(|p| p.values())
                .collect();

            // Assert
            assert!(!fields.is_empty());
            for field in fields {
                let text = field["description"].as_str().unwrap_or_default();
                assert!(
                    !text.is_empty() && !text.contains(['`', '[']),
                    "{}: {field}",
                    stage.name()
                );
            }
        }
    }

    #[test]
    fn schemas_drop_keys_the_validator_ignores() {
        for stage in Stage::value_variants() {
            // Arrange / Act
            let text = schema(*stage).to_string();

            // Assert: `mistyped` does not follow `anyOf` or `allOf`.
            for key in [
                r#""title""#,
                r#""format""#,
                r#""default""#,
                ":true",
                r#""anyOf""#,
                r#""allOf""#,
            ] {
                assert!(!text.contains(key), "{}: {key}", stage.name());
            }
        }
    }

    #[test]
    fn plan_schema_matches_the_validator() {
        // Arrange / Act
        let plan = schema(Stage::Plan);

        // Assert
        assert_eq!(
            plan["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        assert_eq!(
            plan["properties"]["steps"],
            json!({
                "description": "Ordered implementation steps.",
                "type": "array",
                "items": {"type": "string"}
            })
        );
        assert_eq!(
            plan["required"],
            json!(["session_id", "worktree", "branch", "overview"])
        );
        assert_eq!(plan["if"]["required"], json!(["complexity"]));
        assert_eq!(plan["then"]["required"], json!(PLAN_FULL_KEYS));
        let fact = &plan["$defs"]["Fact"];
        assert_eq!(fact["required"], json!(["kind", "value", "source"]));
        assert_eq!(fact["properties"]["value"]["minLength"], 1);
        assert_eq!(
            plan["$defs"]["FactSource"]["enum"],
            json!(["issue", "grounded"])
        );
    }
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Judge tests over the question-shape normalization paths: array-form
//! questions, multi-fault aggregation and per-type criteria hints.

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use crate::{hint_of, json_line, judge_help, judge_offline, log_rows, rejection};

    #[test]
    fn array_questions_are_normalized_to_a_map() {
        // Arrange
        let logs = tempfile::tempdir().unwrap();
        let body =
            r#"{"state":{},"questions":[{"name":"pick","type":"noul","instructions":"Heads?"}]}"#;

        // Act
        let output = judge_offline()
            .env("HWO_LOG_DIR", logs.path())
            .write_stdin(body)
            .output()
            .unwrap();

        // Assert
        assert_eq!(output.status.code(), Some(3));
        let rows = log_rows(logs.path());
        assert_eq!(rows.len(), 1);
        let normalized = rows[0]["normalized"].as_array().unwrap();
        assert!(
            normalized.iter().any(|m| m
                .as_str()
                .unwrap()
                .contains("array questions normalized to map keyed by pick")),
            "{normalized:?}"
        );
    }

    /// An array entry lacking a string `id` or `name` exits 2 naming the index.
    #[test]
    fn array_entry_without_id_or_name_exits_two_naming_the_index() {
        // Arrange
        let body = r#"{"state":{},"questions":[{"name":"ok","type":"noul","instructions":"?"},{"type":"noul","instructions":"?"}]}"#;

        // Act / Assert
        let output = judge_offline().write_stdin(body).output().unwrap();
        assert!(
            rejection(&output)["error"]
                .as_str()
                .unwrap()
                .contains("array question at index 1")
        );
    }

    /// Duplicate array keys exit 2 naming the key and both indices, before any request.
    #[test]
    fn duplicate_array_keys_exit_two_naming_key_and_both_indices() {
        // Arrange
        let body = r#"{"state":{},"questions":[{"name":"pick","type":"noul","instructions":"?"},{"name":"other","type":"noul","instructions":"?"},{"id":"pick","type":"noul","instructions":"?"}]}"#;

        // Act / Assert
        let output = judge_offline().write_stdin(body).output().unwrap();
        let err = rejection(&output);
        let error = err["error"].as_str().unwrap();
        assert!(error.contains("pick"), "{err}");
        assert!(error.contains("index 0 and 2"), "{err}");
        assert_eq!(
            err["hint"].as_str().unwrap(),
            "remove the duplicate or rename one of the questions"
        );
    }

    /// A non-string `id` falls through to a valid string `name`; the question
    /// passes the guards and reaches the provider (fallback exit 3 proves the
    /// request was sent with credentials removed).
    #[test]
    fn non_string_id_falls_back_to_string_name() {
        // Arrange
        let logs = tempfile::tempdir().unwrap();
        let body =
            r#"{"state":{},"questions":[{"id":7,"name":"q","type":"noul","instructions":"?"}]}"#;

        // Act
        let output = judge_offline()
            .env("HWO_LOG_DIR", logs.path())
            .write_stdin(body)
            .output()
            .unwrap();

        // Assert
        assert_eq!(output.status.code(), Some(3));
        let rows = log_rows(logs.path());
        assert_eq!(rows.len(), 1);
        let normalized = rows[0]["normalized"].as_array().unwrap();
        assert!(
            normalized.iter().any(|m| m
                .as_str()
                .unwrap()
                .contains("array questions normalized to map keyed by q")),
            "{normalized:?}"
        );
    }

    /// `questions` that is neither object nor array exits 2 with an array-aware hint.
    #[test]
    fn wrong_type_questions_exit_two_with_array_aware_hint() {
        // Arrange
        let body = r#"{"state":{},"questions":"nope"}"#;

        // Act / Assert
        let output = judge_offline().write_stdin(body).output().unwrap();
        let err = rejection(&output);
        assert!(
            err["error"]
                .as_str()
                .unwrap()
                .contains("neither an object nor an array"),
            "{err}"
        );
        let hint = err["hint"].as_str().unwrap();
        assert!(
            hint.contains("an object") && hint.contains("an array"),
            "{err}"
        );
    }

    /// `judge --help` shows the choice example with its criteria mapping.
    #[test]
    fn multi_fault_question_exits_two_once_naming_every_fault() {
        // Arrange: the verbatim body from the issue.
        let body = r#"{"state":{},"questions":{"pick":{"type":"choice","question":"Which cache?","context":"single node","options":["SQLite","Redis"]}}}"#;

        // Act / Assert
        let output = judge_offline().write_stdin(body).output().unwrap();
        let hint = hint_of(&output);
        for expected in ["context", "options", "question", "instructions", "criteria"] {
            assert!(hint.contains(expected), "{hint} lacks {expected}");
        }
        assert!(hint.contains("requires \"instructions\""), "{hint}");
        assert!(hint.contains("requires \"criteria\""), "{hint}");
    }

    /// After fixing exactly the five named faults, the body passes validation.
    #[test]
    fn fixed_multi_fault_body_passes_validation() {
        // Arrange: the cause-2 question with each fault fixed.
        let body = r#"{"state":{},"questions":{"pick":{"type":"choice","instructions":"Which cache?","criteria":{"SQLite":"embedded","Redis":"in-memory"}}}}"#;

        // Act / Assert: validation passed; the request reaches the provider (exit 3 fallback).
        let output = judge_offline().write_stdin(body).output().unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(json_line(&output.stdout)["fallback"], true);
    }

    /// A score question with 11 levels exits 2, and the hint states the 2 to 10 range.
    #[test]
    fn eleven_level_score_exits_two_naming_the_range() {
        // Arrange
        let body = r#"{"state":{},"questions":{"rate":{"type":"score","instructions":"Rate it","criteria":[0,1,2,3,4,5,6,7,8,9,10]}}}"#;

        // Act / Assert
        let output = judge_offline().write_stdin(body).output().unwrap();
        assert!(hint_of(&output).contains("2 to 10"));
    }
    #[test]
    fn judge_help_contains_choice_criteria_example() {
        // Arrange / Act / Assert
        let help = judge_help();
        assert!(help.contains("criteria"), "{help}");
        assert!(help.contains("choice"), "{help}");
    }

    #[test]
    fn judge_help_contains_the_five_question_shape_rules() {
        // Arrange / Act / Assert
        let help = judge_help();
        let rules = [
            "Questions: a map of name to {type, instructions, criteria}. No other fields.",
            "noul    yes/no probability; criteria optional: {\"true\": \"...\", \"false\": \"...\"}",
            "choice  pick one; criteria required: {option: description}, 2 to 255 options",
            "score   rate on ordered levels; criteria required: array of 2 to 10 level descriptions, lowest first",
            "not supported with --image",
        ];
        for rule in rules {
            assert!(help.contains(rule), "{help}\nlacks: {rule}");
        }
        assert!(help.contains("| hwo judge -"), "{help}");
    }

    #[test]
    fn help_example_json_holds_one_of_each_type_and_passes_validation() {
        // Arrange
        let help = judge_help();
        let start = help.find("Example: echo '").unwrap() + "Example: echo '".len();
        let end = help[start..].find("' | hwo judge -").unwrap() + start;
        let body_text = &help[start..end];
        let body: Value = serde_json::from_str(body_text).unwrap();
        let types: Vec<&str> = body["questions"]
            .as_object()
            .unwrap()
            .values()
            .map(|q| q["type"].as_str().unwrap())
            .collect();

        // Assert: exactly one of each type.
        assert_eq!(types.len(), 3);
        assert_eq!(types.iter().filter(|t| **t == "noul").count(), 1);
        assert_eq!(types.iter().filter(|t| **t == "choice").count(), 1);
        assert_eq!(types.iter().filter(|t| **t == "score").count(), 1);

        // Assert: the body passes validation (reaches the provider, exit 3 fallback).
        let output = judge_offline().write_stdin(body_text).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(3),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

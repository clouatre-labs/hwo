// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

use assert_cmd::Command;
use serde_json::Value;

const BODY: &str =
    r#"{"state":{"n":4},"questions":{"even":{"type":"noul","instructions":"Is n even?"}}}"#;

/// `hwo judge` with Cloudflare credentials removed.
fn judge_offline() -> Command {
    let mut cmd = Command::cargo_bin("hwo").unwrap();
    cmd.arg("judge")
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
        .env_remove("HWO_MODEL")
        .env("HWO_LOG_DIR", env!("CARGO_TARGET_TMPDIR"));
    cmd
}

fn json_line(bytes: &[u8]) -> Value {
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    serde_json::from_str(&text).unwrap()
}

#[test]
fn missing_credentials_print_fallback_and_exit_three() {
    // Arrange
    let logs = tempfile::tempdir().unwrap();

    // Act
    let output = judge_offline()
        .env("HWO_LOG_DIR", logs.path())
        .arg("-")
        .write_stdin(BODY)
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(3));
    let body = json_line(&output.stdout);
    assert_eq!(body["fallback"], true);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("CLOUDFLARE_API_TOKEN")
    );
    let rows = log_rows(logs.path());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["fallback"], true);
    assert_eq!(rows[0]["error"], body["error"]);
}

#[test]
fn malformed_body_exits_two_with_hint() {
    // Arrange
    let body = r#"{"state":{},"questions":{"pick":{"type":"choice","instructions":"Which?"}}}"#;

    // Act
    let output = judge_offline().write_stdin(body).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let err = json_line(&output.stderr);
    assert!(
        err["hint"]
            .as_str()
            .unwrap()
            .contains("add criteria mapping")
    );
}

#[test]
fn too_many_images_exit_two_before_any_request() {
    // Arrange
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("a.png");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
    let mut cmd = judge_offline();
    cmd.args(["-", "--model", "clef"]);
    for _ in 0..5 {
        cmd.arg("--image").arg(&png);
    }

    // Act
    let output = cmd.write_stdin(BODY).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err = json_line(&output.stderr);
    assert!(err["error"].as_str().unwrap().contains("at most 4 images"));
}

/// Array-form questions are converted to a map and reported in `normalized`
/// (the log row carries it when credentials are missing).
/// Score questions with --image exit 2 before any request, naming the conflict.
#[test]
fn score_question_with_image_exits_two_before_any_request() {
    // Arrange
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("a.png");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
    let body = r#"{"state":{},"questions":{"rate":{"type":"score","instructions":"How many?","criteria":["low","high"]}}}"#;

    // Act
    let output = judge_offline()
        .arg("-")
        .arg("--image")
        .arg(&png)
        .write_stdin(body)
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let err = json_line(&output.stderr);
    assert!(err["error"].as_str().unwrap().contains("rate"));
    assert_eq!(
        err["hint"].as_str().unwrap(),
        "score questions are not supported with images; drop --image or change the type"
    );
}

/// Bodies over 256 KiB exit 2 naming the cap, before any request.
#[test]
fn oversize_body_exits_two_naming_the_cap() {
    // Arrange
    let filler = "x".repeat(256 * 1024);
    let body = format!(
        r#"{{"state":"{filler}","questions":{{"q":{{"type":"noul","instructions":"?"}}}}}}"#
    );

    // Act
    let output = judge_offline().write_stdin(body).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let err = json_line(&output.stderr);
    assert!(err["error"].as_str().unwrap().contains("256 KiB"));
    assert_eq!(
        err["hint"].as_str().unwrap(),
        "trim the state or split the questions across several judge calls"
    );
}

/// A noul question with --image passes the guards and reaches the provider
/// (fallback exit 3 proves the request was sent with credentials removed).
#[test]
fn noul_question_with_image_reaches_the_provider() {
    // Arrange
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("a.png");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();

    // Act
    let output = judge_offline()
        .arg("-")
        .arg("--image")
        .arg(&png)
        .write_stdin(BODY)
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(3));
    let body = json_line(&output.stdout);
    assert_eq!(body["fallback"], true);
}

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

    // Act
    let output = judge_offline().write_stdin(body).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err = json_line(&output.stderr);
    assert!(
        err["error"]
            .as_str()
            .unwrap()
            .contains("array question at index 1"),
        "{err}"
    );
}

/// Duplicate array keys exit 2 naming the key and both indices, before any request.
#[test]
fn duplicate_array_keys_exit_two_naming_key_and_both_indices() {
    // Arrange
    let body = r#"{"state":{},"questions":[{"name":"pick","type":"noul","instructions":"?"},{"name":"other","type":"noul","instructions":"?"},{"id":"pick","type":"noul","instructions":"?"}]}"#;

    // Act
    let output = judge_offline().write_stdin(body).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let err = json_line(&output.stderr);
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
    let body = r#"{"state":{},"questions":[{"id":7,"name":"q","type":"noul","instructions":"?"}]}"#;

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

    // Act
    let output = judge_offline().write_stdin(body).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err = json_line(&output.stderr);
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
fn judge_help_contains_choice_criteria_example() {
    // Arrange / Act
    let output = Command::cargo_bin("hwo")
        .unwrap()
        .args(["judge", "--help"])
        .output()
        .unwrap();

    // Assert
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("criteria"), "{help}");
    assert!(help.contains("choice"), "{help}");
}

/// Two invalid specs produce one exit 2 naming both questions with their fixes.
#[test]
fn two_invalid_questions_are_aggregated_in_one_error() {
    // Arrange
    let body = r#"{"state":{},"questions":{"a":{"type":"choice","instructions":"Which?"},"b":{"type":"noul"}}}"#;

    // Act
    let output = judge_offline().write_stdin(body).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let err = json_line(&output.stderr);
    let error = err["error"].as_str().unwrap();
    assert!(error.contains("questions.a"), "{error}");
    assert!(error.contains("questions.b"), "{error}");
    let hint = err["hint"].as_str().unwrap();
    assert!(
        hint.contains(
            "questions.a.criteria: choice question requires \"criteria\" as an object of {option: description}"
        ),
        "{hint}"
    );
    assert!(
        hint.contains("questions.b.instructions: noul question requires \"instructions\""),
        "{hint}"
    );
    assert!(hint.contains(';'), "{hint}");
}

/// The rows of the single log file in `dir`.
fn log_rows(dir: &std::path::Path) -> Vec<Value> {
    let file = std::fs::read_dir(dir).unwrap().next().unwrap().unwrap();
    std::fs::read_to_string(file.path())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn rejected_body_is_logged() {
    // Arrange
    let logs = tempfile::tempdir().unwrap();

    // Act
    let output = judge_offline()
        .env("HWO_LOG_DIR", logs.path())
        .write_stdin("not json")
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let rows = log_rows(logs.path());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["stage"], "judge");
    assert!(
        rows[0]["rejected"]
            .as_str()
            .unwrap()
            .contains("not valid JSON")
    );
    assert!(rows[0].get("error").is_none());
}

#[test]
fn log_failure_is_reported_in_the_output() {
    // Arrange
    let blocker = tempfile::NamedTempFile::new().unwrap();

    // Act
    let output = judge_offline()
        .env("HWO_LOG_DIR", blocker.path())
        .write_stdin(BODY)
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(3));
    let body = json_line(&output.stdout);
    assert!(
        body["log_error"]
            .as_str()
            .unwrap()
            .contains("cannot append")
    );
}

#[test]
fn relative_log_and_state_dirs_are_ignored_for_home() {
    // Arrange
    let (cwd, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());

    // Act
    let output = judge_offline()
        .current_dir(cwd.path())
        .env("HWO_LOG_DIR", "logs")
        .env("XDG_STATE_HOME", "state")
        .env("HOME", home.path())
        .write_stdin(BODY)
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(3));
    assert!(std::fs::read_dir(cwd.path()).unwrap().next().is_none());
    assert_eq!(log_rows(&home.path().join(".local/state/hwo")).len(), 1);
}

/// Live: needs CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID.
#[test]
#[ignore = "live Cloudflare call"]
fn live_judge_reads_file_and_stdin() {
    // Arrange
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("q.json");
    std::fs::write(&file, BODY).unwrap();

    for (arg, stdin) in [(file.to_str().unwrap(), ""), ("-", BODY)] {
        // Act
        let output = Command::cargo_bin("hwo")
            .unwrap()
            .args(["judge", arg])
            .env("HWO_LOG_DIR", dir.path())
            .write_stdin(stdin)
            .output()
            .unwrap();

        // Assert
        assert_eq!(output.status.code(), Some(0));
        let body = json_line(&output.stdout);
        assert!(body["answers"]["even"].is_object(), "{body}");
        assert!(body["model"].is_string() && body["normalized"].is_array());
        assert!(body.get("usage").is_some());
    }
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

use assert_cmd::Command;
use serde_json::Value;

const BODY: &str =
    r#"{"state":{"n":4},"questions":{"even":{"type":"noul","instructions":"Is n even?"}}}"#;

const TOKEN_LIMIT_PAYLOAD: &str = r#"{"success":false,"errors":[{"code":0,"message":"Request requires 233432 tokens; the maximum is 65536"}]}"#;
const AUTH_ERROR_PAYLOAD: &str =
    r#"{"success":false,"errors":[{"code":10000,"message":"Authentication error"}]}"#;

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

/// Offline judge pointed at a one-shot local HTTP mock with test credentials.
fn judge_with_mock(status_line: &str, payload: &str) -> Command {
    let mut cmd = judge_offline();
    cmd.env("HWO_API_BASE", serve_once(status_line, payload))
        .env("CLOUDFLARE_API_TOKEN", "test-token")
        .env("CLOUDFLARE_ACCOUNT_ID", "test-account");
    cmd
}

fn json_line(bytes: &[u8]) -> Value {
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    serde_json::from_str(&text).unwrap()
}

/// The stderr JSON of an exit-2 rejection, asserting the code and empty stdout.
fn rejection(output: &std::process::Output) -> Value {
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    json_line(&output.stderr)
}

fn hint_of(output: &std::process::Output) -> String {
    rejection(output)["hint"].as_str().unwrap().to_string()
}

/// `judge --help` stdout as text.
fn judge_help() -> String {
    let output = Command::cargo_bin("hwo")
        .unwrap()
        .args(["judge", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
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

/// One raw HTTP response served on a local listener, for API mocking.
fn serve_once(status_line: &str, payload: &str) -> String {
    use std::io::{Read, Write};
    let (status_line, payload) = (status_line.to_string(), payload.to_string());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        // Serve the same response to every connection, so client retries
        // (after a transient transport error) still get a well-formed reply.
        while let Ok((mut sock, _)) = listener.accept() {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match sock.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf).into_owned();
                        if let Some(pos) = text.find("\r\n\r\n") {
                            let len = text[pos..]
                                .lines()
                                .find_map(|l| {
                                    l.split_once(':')
                                        .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if buf.len() >= pos + 4 + len {
                                break;
                            }
                        }
                        if buf.len() > 1 << 20 {
                            break;
                        }
                    }
                }
            }
            let body = payload.as_bytes();
            let mut head = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            head.push_str(std::str::from_utf8(body).unwrap());
            let _ = sock.write_all(head.as_bytes());
        }
    });
    format!("http://{addr}")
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

    // Act / Assert
    let output = judge_offline().write_stdin(body).output().unwrap();
    let hint = hint_of(&output);
    assert!(hint.contains("add criteria mapping"), "{hint}");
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

    // Act / Assert
    let output = cmd.write_stdin(BODY).output().unwrap();
    assert!(
        rejection(&output)["error"]
            .as_str()
            .unwrap()
            .contains("at most 4 images")
    );
}

/// Score questions with --image exit 2 before any request, naming the conflict.
#[test]
fn score_question_with_image_exits_two_before_any_request() {
    // Arrange
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("a.png");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
    let body = r#"{"state":{},"questions":{"rate":{"type":"score","instructions":"How many?","criteria":["low","high"]}}}"#;

    // Act / Assert
    let output = judge_offline()
        .arg("-")
        .arg("--image")
        .arg(&png)
        .write_stdin(body)
        .output()
        .unwrap();
    let err = rejection(&output);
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

    // Act / Assert
    let output = judge_offline().write_stdin(body).output().unwrap();
    let err = rejection(&output);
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

    // Act / Assert
    let output = judge_offline()
        .arg("-")
        .arg("--image")
        .arg(&png)
        .write_stdin(BODY)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(json_line(&output.stdout)["fallback"], true);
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
fn judge_help_contains_choice_criteria_example() {
    // Arrange / Act / Assert
    let help = judge_help();
    assert!(help.contains("criteria"), "{help}");
    assert!(help.contains("choice"), "{help}");
}

/// Two invalid specs produce one exit 2 naming both questions with their fixes.
#[test]
fn two_invalid_questions_are_aggregated_in_one_error() {
    // Arrange
    let body = r#"{"state":{},"questions":{"a":{"type":"choice","instructions":"Which?"},"b":{"type":"noul"}}}"#;

    // Act / Assert
    let output = judge_offline().write_stdin(body).output().unwrap();
    let err = rejection(&output);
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

/// The five question-shape rule lines are in `judge --help`, above the example.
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

/// The `--help` example extracts to one noul, one choice and one score question
/// that pass validation (the binary accepts the body: it reaches the provider,
/// which exits 3 because credentials are removed).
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

/// The issue's cause-2 question exits 2 once, with all five faults named in one hint.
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

/// Request-build-and-run table over mocked API responses: a token-limit 422
/// exits 2 naming N, M and the shorten-state fix; any other API error still
/// exits 3 with `fallback: true`.
#[test]
fn mocked_api_errors_route_to_expected_exits() {
    // Arrange: (status line, payload, expected code, expected hint parts, expected error part)
    #[allow(clippy::type_complexity)]
    let cases: [(&str, &str, i32, Option<[&str; 3]>, Option<&str>); 2] = [
        (
            "HTTP/1.1 422 Unprocessable Entity",
            TOKEN_LIMIT_PAYLOAD,
            2,
            Some(["233432", "65536", "shorten"]),
            None,
        ),
        (
            "HTTP/1.1 400 Bad Request",
            AUTH_ERROR_PAYLOAD,
            3,
            None,
            Some("Authentication error"),
        ),
    ];

    for (status, payload, code, hint_parts, error_part) in cases {
        // Act
        let output = judge_with_mock(status, payload)
            .write_stdin(BODY)
            .output()
            .unwrap();

        // Assert
        assert_eq!(
            output.status.code(),
            Some(code),
            "{status}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        if let Some(parts) = hint_parts {
            let err = json_line(&output.stderr);
            let hint = err["hint"].as_str().unwrap();
            for part in parts {
                assert!(hint.contains(part), "{hint} lacks {part}");
            }
        }
        if let Some(part) = error_part {
            let body = json_line(&output.stdout);
            assert_eq!(body["fallback"], true);
            assert!(body["error"].as_str().unwrap().contains(part));
        }
    }
}

/// The token-limit rejection writes exactly one rejected log row, no error row.
#[test]
fn token_limit_rejection_writes_exactly_one_rejected_row() {
    // Arrange
    let logs = tempfile::tempdir().unwrap();

    // Act
    let output = judge_with_mock("HTTP/1.1 422 Unprocessable Entity", TOKEN_LIMIT_PAYLOAD)
        .env("HWO_LOG_DIR", logs.path())
        .write_stdin(BODY)
        .output()
        .unwrap();

    // Assert
    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = log_rows(logs.path());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["stage"], "judge");
    assert_eq!(rows[0]["fallback"], false);
    assert!(rows[0]["rejected"].as_str().unwrap().contains("233432"));
    assert!(rows[0].get("error").is_none());
}

#[test]
fn log_failure_is_reported_in_the_output() {
    // Arrange
    let blocker = tempfile::NamedTempFile::new().unwrap();

    // Act / Assert
    let output = judge_offline()
        .env("HWO_LOG_DIR", blocker.path())
        .write_stdin(BODY)
        .output()
        .unwrap();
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

    // Act / Assert
    let output = judge_offline()
        .current_dir(cwd.path())
        .env("HWO_LOG_DIR", "logs")
        .env("XDG_STATE_HOME", "state")
        .env("HOME", home.path())
        .write_stdin(BODY)
        .output()
        .unwrap();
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
        // Act / Assert
        let output = Command::cargo_bin("hwo")
            .unwrap()
            .args(["judge", arg])
            .env("HWO_LOG_DIR", dir.path())
            .write_stdin(stdin)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0));
        let body = json_line(&output.stdout);
        assert!(body["answers"]["even"].is_object(), "{body}");
        assert!(body["model"].is_string() && body["normalized"].is_array());
        assert!(body.get("usage").is_some());
    }
}

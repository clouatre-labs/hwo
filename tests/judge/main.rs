// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

use assert_cmd::Command;
use serde_json::Value;

mod http;
mod normalization;
pub(crate) const BODY: &str =
    r#"{"state":{"n":4},"questions":{"even":{"type":"noul","instructions":"Is n even?"}}}"#;

/// `hwo judge` with Cloudflare credentials removed.
pub(crate) fn judge_offline() -> Command {
    let mut cmd = Command::cargo_bin("hwo").unwrap();
    cmd.arg("judge")
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
        .env_remove("HWO_MODEL")
        .env("HWO_LOG_DIR", env!("CARGO_TARGET_TMPDIR"));
    cmd
}

/// Offline judge pointed at a one-shot local HTTP mock with test credentials.
pub(crate) fn judge_with_mock(status_line: &str, payload: &str) -> Command {
    let mut cmd = judge_offline();
    cmd.env("HWO_API_BASE", serve_once(status_line, payload))
        .env("CLOUDFLARE_API_TOKEN", "test-token")
        .env("CLOUDFLARE_ACCOUNT_ID", "test-account");
    cmd
}

pub(crate) fn json_line(bytes: &[u8]) -> Value {
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    serde_json::from_str(&text).unwrap()
}

/// The stderr JSON of an exit-2 rejection, asserting the code and empty stdout.
pub(crate) fn rejection(output: &std::process::Output) -> Value {
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    json_line(&output.stderr)
}

/// `judge --help` stdout as text.
pub(crate) fn judge_help() -> String {
    let output = Command::cargo_bin("hwo")
        .unwrap()
        .args(["judge", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

/// The rows of the single log file in `dir`.
pub(crate) fn log_rows(dir: &std::path::Path) -> Vec<Value> {
    let file = std::fs::read_dir(dir).unwrap().next().unwrap().unwrap();
    std::fs::read_to_string(file.path())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// One raw HTTP response served on a local listener, for API mocking.
pub(crate) fn serve_once(status_line: &str, payload: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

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

    /// A score question with --image passes the guards and reaches the provider
    /// (fallback exit 3 proves the request was sent with credentials removed).
    #[test]
    fn score_question_with_image_reaches_the_provider() {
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
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(json_line(&output.stdout)["fallback"], true);
    }

    /// Two invalid specs produce one exit 2 naming both faults and the question shape.
    #[test]
    fn two_invalid_questions_are_aggregated_in_one_error() {
        // Arrange
        let body = r#"{"state":{},"questions":{"a":{"type":"choice","instructions":"Which?"},"b":{"type":"noul"}}}"#;

        // Act / Assert
        let output = judge_offline().write_stdin(body).output().unwrap();
        let err = rejection(&output);
        let error = err["error"].as_str().unwrap();
        assert!(error.contains("questions.a.criteria: "), "{error}");
        assert!(error.contains("questions.b.instructions: "), "{error}");
        let hint = err["hint"].as_str().unwrap();
        assert!(hint.contains("{option: description}"), "{hint}");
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
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Judge tests over the mocked Clef API: rejected input to exit 2 and other
//! API errors to the exit 3 fallback, plus rejected-row logging.

const TOKEN_LIMIT_PAYLOAD: &str = r#"{"success":false,"errors":[{"code":0,"message":"Request requires 233432 tokens; the maximum is 65536"}]}"#;
const AUTH_ERROR_PAYLOAD: &str =
    r#"{"success":false,"errors":[{"code":10000,"message":"Authentication error"}]}"#;
const ANSWERED_PAYLOAD: &str = r#"{"success":true,"errors":[],"result":{"answers":{"even":{"type":"noul","noul":0.9}},"model":"clef-2","usage":{}}}"#;
#[cfg(test)]
mod tests {
    use super::{ANSWERED_PAYLOAD, AUTH_ERROR_PAYLOAD, TOKEN_LIMIT_PAYLOAD};
    use crate::{BODY, json_line, judge_with_mock, log_rows, rejection};
    use std::io::Write;

    #[test]
    fn mocked_api_errors_route_to_expected_exits() {
        // Arrange: (status line, payload, expected code, expected error part)
        let echo = r#"{"success":false,"errors":[{"message":"bad input for test-account"}]}"#;
        let cases = [
            (
                "HTTP/1.1 400 Bad Request",
                echo,
                2,
                "bad input for [redacted]",
            ),
            (
                "HTTP/1.1 413 Payload Too Large",
                TOKEN_LIMIT_PAYLOAD,
                2,
                "233432 tokens",
            ),
            (
                "HTTP/1.1 422 Unprocessable Entity",
                TOKEN_LIMIT_PAYLOAD,
                2,
                "233432 tokens",
            ),
            (
                "HTTP/1.1 401 Unauthorized",
                AUTH_ERROR_PAYLOAD,
                3,
                "Authentication error",
            ),
            (
                "HTTP/1.1 413 Payload Too Large",
                "<html>from a proxy</html>",
                3,
                "json: expected value at line 1 column 1 (HTTP 413)",
            ),
        ];

        for (status, payload, code, part) in cases {
            // Act
            let output = judge_with_mock(status, payload)
                .write_stdin(BODY)
                .output()
                .unwrap();

            // Assert
            assert_eq!(output.status.code(), Some(code), "{status}");
            let body = if code == 2 {
                let err = rejection(&output);
                let hint = err["hint"].as_str().unwrap();
                assert!(hint.starts_with("fix what `error` names; "), "{hint}");
                assert!(hint.contains("no other fields"), "{hint}");
                err
            } else {
                let body = json_line(&output.stdout);
                assert_eq!(body["fallback"], true);
                body
            };
            assert!(body["error"].as_str().unwrap().contains(part), "{body}");
        }
    }

    /// Chunked framing matters: `read_json` would report this timeout as a JSON error.
    #[test]
    fn stalled_chunked_body_reports_the_timeout() {
        // Arrange: headers arrive, then the socket stays open without a body
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut held = Vec::new();
            while let Ok((mut sock, _)) = listener.accept() {
                let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
                let _ = sock.write_all(head);
                held.push(sock);
            }
        });

        // Act
        let output = judge_with_mock("HTTP/1.1 200 OK", ANSWERED_PAYLOAD)
            .env("HWO_API_BASE", base)
            .args(["--timeout", "1"])
            .write_stdin(BODY)
            .output()
            .unwrap();

        // Assert
        assert_eq!(output.status.code(), Some(3));
        let body = json_line(&output.stdout);
        assert_eq!(body["fallback"], true);
        assert_eq!(body["error"], "timeout: global (HTTP 200)");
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

    fn git_repo() -> tempfile::TempDir {
        let repo = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(status.success());
        repo
    }

    #[test]
    fn rows_inside_a_session_worktree_carry_the_session_id() {
        // Arrange: an answered call, a rejected body and a token-limit rejection
        let repo = git_repo();
        let cwd = repo.path().join(".worktrees/1766100000");
        std::fs::create_dir_all(&cwd).unwrap();
        let logs = tempfile::tempdir().unwrap();
        let cases = [
            ("HTTP/1.1 200 OK", ANSWERED_PAYLOAD, BODY, 0),
            ("HTTP/1.1 200 OK", ANSWERED_PAYLOAD, "not json", 2),
            (
                "HTTP/1.1 422 Unprocessable Entity",
                TOKEN_LIMIT_PAYLOAD,
                BODY,
                2,
            ),
        ];

        for (status, payload, body, code) in cases {
            // Act
            let output = judge_with_mock(status, payload)
                .current_dir(&cwd)
                .env("HWO_LOG_DIR", logs.path())
                .write_stdin(body)
                .output()
                .unwrap();

            // Assert
            assert_eq!(output.status.code(), Some(code), "{body}");
        }
        let rows = log_rows(logs.path());
        assert_eq!(rows.len(), 3);
        for row in rows {
            assert_eq!(row["session"], "1766100000", "{row}");
        }
    }

    #[test]
    fn a_row_outside_a_session_worktree_holds_a_null_session() {
        // Arrange
        let repo = git_repo();
        let logs = tempfile::tempdir().unwrap();

        // Act
        let output = judge_with_mock("HTTP/1.1 200 OK", ANSWERED_PAYLOAD)
            .current_dir(repo.path())
            .env("HWO_LOG_DIR", logs.path())
            .write_stdin(BODY)
            .output()
            .unwrap();

        // Assert
        assert_eq!(output.status.code(), Some(0));
        let rows = log_rows(logs.path());
        assert_eq!(rows[0].get("session"), Some(&serde_json::Value::Null));
    }
}

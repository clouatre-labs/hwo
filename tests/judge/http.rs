// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Judge tests over the mocked Clef API: token-limit routing to exit 2 and
//! other API errors to the exit 3 fallback, plus rejected-row logging.

const TOKEN_LIMIT_PAYLOAD: &str = r#"{"success":false,"errors":[{"code":0,"message":"Request requires 233432 tokens; the maximum is 65536"}]}"#;
const AUTH_ERROR_PAYLOAD: &str =
    r#"{"success":false,"errors":[{"code":10000,"message":"Authentication error"}]}"#;
#[cfg(test)]
mod tests {
    use super::{AUTH_ERROR_PAYLOAD, TOKEN_LIMIT_PAYLOAD};
    use crate::{BODY, json_line, judge_with_mock, log_rows};

    #[test]
    fn mocked_api_errors_route_to_expected_exits() {
        // Arrange: (status line, payload, expected code, expected hint parts, expected error part)
        #[expect(clippy::type_complexity)]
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
}

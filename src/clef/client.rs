// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Clef HTTP client: credentials, redaction, retries, envelope unwrap and
//! the single `Clef::call` entry point (SPEC §5).

use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Retries after the first attempt, on 429 and transport errors only.
const RETRIES: u32 = 2;
const BACKOFF: Duration = Duration::from_millis(500);
const RETRY_AFTER_MAX: Duration = Duration::from_secs(10);
/// Cloudflare 429 error codes for an exhausted daily allocation: never retried.
const QUOTA_CODES: [u64; 2] = [3036, 4006];
const API: &str = "https://api.cloudflare.com/client/v4/accounts";
/// API base override; tests point it at a local listener, never set in production.
const API_BASE_ENV: &str = "HWO_API_BASE";
const NO_CREDENTIALS: &str = "CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID must both be set";

/// Cloudflare credentials from `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID`.
struct Credentials {
    token: String,
    account_id: String,
}

/// Both values set and non-empty, else `None` (fallback, not an error).
fn credentials() -> Option<Credentials> {
    let get = |k| std::env::var(k).ok().map(|v: String| v.trim().to_string());
    let token = get("CLOUDFLARE_API_TOKEN").filter(|v| !v.is_empty())?;
    let account_id = get("CLOUDFLARE_ACCOUNT_ID").filter(|v| !v.is_empty())?;
    Some(Credentials { token, account_id })
}

/// Replace token and account id occurrences so secrets never surface.
fn redact(text: &str, creds: &Credentials) -> String {
    text.replace(&creds.token, "[redacted]")
        .replace(&creds.account_id, "[redacted]")
}

/// Delay before retry `attempt + 1`, or `None` after the last retry: the
/// server's `Retry-After` when given, else a linear backoff.
fn retry_delay(retry_after: Option<Duration>, attempt: u32) -> Option<Duration> {
    (attempt < RETRIES).then(|| retry_after.unwrap_or(BACKOFF * (attempt + 1)))
}

/// `Retry-After` in seconds, as Cloudflare sends it, capped at 10 s.
fn retry_after(value: &str) -> Option<Duration> {
    let secs = value.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(secs).min(RETRY_AFTER_MAX))
}

/// A 429 whose `errors[].code` says the daily allocation is exhausted.
fn quota_exhausted(payload: &Value) -> bool {
    payload["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|e| e["code"].as_u64().is_some_and(|c| QUOTA_CODES.contains(&c)))
}

/// The clef call failed: either the provider rejected the request as too long
/// (exit 2 input error) or anything else (fallback, exit 3 environment error).
#[derive(Debug)]
pub enum CallError {
    /// HTTP 422 `Request requires N tokens; the maximum is M`.
    TokenLimit { required: u64, maximum: u64 },
    /// The redacted fallback reason.
    Other(String),
}

impl CallError {
    /// The fallback reason text; a token limit never reaches the fallback path.
    pub fn fallback(&self) -> String {
        match self {
            CallError::TokenLimit { .. } => "token limit".to_string(),
            CallError::Other(text) => text.clone(),
        }
    }
}

/// `Some((required, maximum))` when status is 422 and `errors[].message`
/// contains `Request requires N tokens; the maximum is M` anywhere in the
/// text (an `AiError` wrapper prefix or a request-id / HTTP-status suffix is
/// tolerated); `None` on any mismatch (status, wording, non-numeric counts).
fn token_limit(status: u16, payload: &Value) -> Option<(u64, u64)> {
    if status != 422 {
        return None;
    }
    payload["errors"].as_array()?.iter().find_map(|e| {
        let text = e["message"].as_str()?;
        let text = text.split_once("Request requires ")?.1;
        let (required, text) = text.split_once(" tokens; the maximum is ")?;
        let required = required.parse::<u64>().ok()?;
        let digits_end = text
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len());
        let digits = &text[..digits_end];
        if digits.is_empty() {
            return None;
        }
        let maximum = digits.parse::<u64>().ok()?;
        Some((required, maximum))
    })
}

/// Unwrap the REST envelope to `{answers, model, usage}`; `success: false`
/// or a non-empty `errors` becomes the error text.
fn unwrap_envelope(status: u16, payload: &Value, model: &str) -> Result<Value, String> {
    let messages: Vec<String> = payload["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| {
            e["message"]
                .as_str()
                .map_or_else(|| e.to_string(), str::to_string)
        })
        .collect();
    let result = &payload["result"];
    if !messages.is_empty() || payload["success"] != json!(true) || !result["answers"].is_object() {
        let text = if messages.is_empty() {
            "cloudflare returned an unexpected response envelope".to_string()
        } else {
            messages.join("; ")
        };
        return Err(format!("{text} (HTTP {status})"));
    }
    Ok(json!({
        "answers": result["answers"],
        "model": result.get("model").cloned().unwrap_or_else(|| json!(model)),
        "usage": result["usage"],
    }))
}

/// The resolved model and one HTTP agent, shared by every request of the process.
pub struct Clef {
    pub model: &'static str,
    agent: ureq::Agent,
}

impl Clef {
    pub fn new(model: &'static str) -> Clef {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .new_agent();
        Clef { model, agent }
    }

    /// One request with `model` injected; retries share one `timeout` budget
    /// (default 30 s, 60 s with images). `Err` is a token limit (input) or
    /// the redacted fallback reason.
    pub fn call(&self, body: &Value, timeout: Option<Duration>) -> Result<Value, CallError> {
        let creds = credentials().ok_or_else(|| CallError::Other(NO_CREDENTIALS.to_string()))?;
        let mut body = body.clone();
        body["model"] = json!(self.model);
        let secs = if body.get("images").is_some() { 60 } else { 30 };
        let deadline = Instant::now() + timeout.unwrap_or(Duration::from_secs(secs));
        let left = || deadline.saturating_duration_since(Instant::now());
        let base = std::env::var(API_BASE_ENV).unwrap_or_else(|_| API.to_string());
        let url = [
            base,
            creds.account_id.clone(),
            "ai/run/@cf/cloudflare".into(),
            self.model.into(),
        ]
        .join("/");
        let mut attempt = 0;
        let result = loop {
            let sent = (self.agent.post(&url).config())
                .timeout_global(Some(left()))
                .build()
                .header("Authorization", &format!("Bearer {}", creds.token))
                .send_json(&body);
            let (delay, error) = match sent {
                Err(ureq::Error::Timeout(t)) => {
                    break Err(CallError::Other(format!("timeout: {t}")));
                }
                Err(e) => (retry_delay(None, attempt), CallError::Other(e.to_string())),
                Ok(mut response) => {
                    let status = response.status().as_u16();
                    let wait = (response.headers().get("retry-after"))
                        .and_then(|v| v.to_str().ok())
                        .and_then(retry_after);
                    let payload: Value = response.body_mut().read_json().unwrap_or(Value::Null);
                    let result = unwrap_envelope(status, &payload, self.model);
                    if status != 429 || quota_exhausted(&payload) {
                        if let Some((required, maximum)) = token_limit(status, &payload) {
                            break Err(CallError::TokenLimit { required, maximum });
                        }
                        break result.map_err(CallError::Other);
                    }
                    let error = result
                        .err()
                        .map(CallError::Other)
                        .unwrap_or_else(|| CallError::Other(format!("HTTP {status}")));
                    (retry_delay(wait, attempt), error)
                }
            };
            match delay.filter(|d| *d < left()) {
                Some(delay) => std::thread::sleep(delay),
                None => break Err(error),
            }
            attempt += 1;
        };
        result.map_err(|e| match e {
            other @ CallError::TokenLimit { .. } => other,
            CallError::Other(text) => CallError::Other(redact(&text, &creds)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_reads_seconds_capped_at_ten_seconds() {
        // Arrange / Act / Assert
        assert_eq!(retry_after(" 3 "), Some(Duration::from_secs(3)));
        assert_eq!(retry_after("120"), Some(RETRY_AFTER_MAX));
    }

    #[test]
    fn retry_after_ignores_http_dates_and_garbage() {
        // Arrange / Act / Assert
        assert_eq!(retry_after("Sat, 19 Dec 2026 12:00:04 GMT"), None);
        assert_eq!(retry_after("soon"), None);
    }

    #[test]
    fn retry_backs_off_and_stops_after_two_retries() {
        // Arrange / Act / Assert
        assert_eq!(retry_delay(None, 0), Some(BACKOFF));
        assert_eq!(retry_delay(None, 1), Some(BACKOFF * 2));
        assert_eq!(
            retry_delay(Some(Duration::from_secs(3)), 0),
            Some(Duration::from_secs(3))
        );
        assert_eq!(retry_delay(Some(Duration::from_secs(1)), RETRIES), None);
    }

    #[test]
    fn quota_codes_fail_fast_and_rate_limits_retry() {
        // Arrange
        let quota = json!({"success": false, "errors": [{"code": 3036, "message": "daily limit"}]});
        let rate = json!({"success": false, "errors": [{"code": 971, "message": "slow down"}]});

        // Act / Assert
        assert!(quota_exhausted(&quota));
        assert!(!quota_exhausted(&rate));
        assert!(!quota_exhausted(&Value::Null));
    }

    #[test]
    fn redact_strips_token_and_account_id() {
        // Arrange
        let creds = Credentials {
            token: "tok-123".into(),
            account_id: "acct-456".into(),
        };
        let text = "POST /accounts/acct-456/ai/run failed: Bearer tok-123 rejected";

        // Act
        let out = redact(text, &creds);

        // Assert
        assert!(!out.contains("tok-123") && !out.contains("acct-456"));
        assert_eq!(out.matches("[redacted]").count(), 2);
    }

    #[test]
    fn envelope_unwraps_result() {
        // Arrange
        let payload = json!({"success": true, "errors": [], "result": {"answers": {"q": {"noul": 0.9}}, "model": "clef-2", "usage": {"t": 1}}});

        // Act
        let out = unwrap_envelope(200, &payload, "clef-2").unwrap();

        // Assert
        assert_eq!(
            out,
            json!({"answers": {"q": {"noul": 0.9}}, "model": "clef-2", "usage": {"t": 1}})
        );
    }

    #[test]
    fn envelope_errors_become_the_fallback_text() {
        // Arrange
        let payload = json!({"success": false, "errors": [{"code": 10000, "message": "Authentication error"}], "result": null});

        // Act
        let err = unwrap_envelope(401, &payload, "clef-2").unwrap_err();

        // Assert
        assert_eq!(err, "Authentication error (HTTP 401)");
    }

    #[test]
    fn token_limit_parses_the_provider_message() {
        // Arrange
        let payload = json!({
            "success": false,
            "errors": [{"code": 0, "message": "Request requires 233432 tokens; the maximum is 65536"}],
        });
        let wrapped = json!({
            "success": false,
            "errors": [{"code": 0, "message": "AiError: AiError: Request requires 240247 tokens; the maximum is 65536 (b1c720c8-dcc9-408f-b10b-b462ccb7ce30) (HTTP 422)"}],
        });

        // Act / Assert: both the legacy bare message and the recorded live
        // wrapped message parse to the required/maximum pair.
        assert_eq!(token_limit(422, &payload), Some((233432, 65536)));
        assert_eq!(token_limit(422, &wrapped), Some((240247, 65536)));
    }

    #[test]
    fn token_limit_ignores_mismatches() {
        // Arrange
        let payload = json!({"errors": [{"message": "Request requires 233432 tokens; the maximum is 65536"}]});
        let garbled =
            json!({"errors": [{"message": "Request requires many tokens; the maximum is some"}]});
        let other_wording = json!({"errors": [{"message": "prompt is too long"}]});
        let wrapped_non_numeric = json!({"errors": [{"message": "AiError: Request requires many tokens; the maximum is some (HTTP 422)"}]});
        let wrapped_empty_maximum = json!({"errors": [{"message": "AiError: Request requires 233432 tokens; the maximum is (HTTP 422)"}]});

        // Act / Assert: wrong status, non-numeric counts, other wording, and
        // empty maximum digit runs are all None.
        assert_eq!(token_limit(400, &payload), None);
        assert_eq!(token_limit(422, &garbled), None);
        assert_eq!(token_limit(422, &other_wording), None);
        assert_eq!(token_limit(422, &Value::Null), None);
        assert_eq!(token_limit(422, &wrapped_non_numeric), None);
        assert_eq!(token_limit(422, &wrapped_empty_maximum), None);
    }

    /// Live: needs CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID.
    #[test]
    #[ignore = "live Cloudflare call"]
    fn live_call_returns_answers() {
        // Arrange
        let body = json!({"state": {"n": 4}, "questions": {"even": {"type": "noul", "instructions": "Is n even?"}}});

        // Act
        let out = Clef::new("clef-2").call(&body, None).unwrap();

        // Assert
        assert!(out["answers"]["even"].is_object(), "{out}");
    }
}

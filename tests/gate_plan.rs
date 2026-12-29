// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

use std::fs;
use std::process::Command as Std;

use assert_cmd::Command;
use serde_json::{Value, json};
use tempfile::TempDir;

const ID: &str = "1766100000";

/// A temp git repo whose session dir holds `issue-10.json` and a plan with
/// `facts`, plus a log dir.
fn repo(facts: Value) -> (TempDir, TempDir) {
    let tmp = TempDir::new().unwrap();
    let status = Std::new("git")
        .args(["init", "-q"])
        .current_dir(tmp.path())
        .status()
        .unwrap();
    assert!(status.success());
    let dir = tmp.path().join(".git/hwo").join(ID);
    fs::create_dir_all(&dir).unwrap();
    let snapshot =
        json!({"number": 10, "title": "gate plan", "body": "Use zai-coding.", "url": "u"});
    fs::write(dir.join("issue-10.json"), snapshot.to_string()).unwrap();
    let plan = json!({
        "session_id": ID, "worktree": "w", "branch": "b", "complexity": "simple",
        "overview": "Read the API key from the env.", "external_facts": facts,
    });
    fs::write(dir.join("02-plan.json"), plan.to_string()).unwrap();
    (tmp, TempDir::new().unwrap())
}

/// `hwo gate plan` offline, logging into `logs`.
fn gate(repo: &TempDir, logs: &TempDir) -> (Option<i32>, Value, Vec<Value>) {
    let output = Command::cargo_bin("hwo")
        .unwrap()
        .current_dir(repo.path())
        .args(["gate", "plan", "--session", ID])
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
        .env("HWO_LOG_DIR", logs.path())
        .output()
        .unwrap();
    let file = fs::read_dir(logs.path()).unwrap().next().unwrap().unwrap();
    let rows = fs::read_to_string(file.path())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    (
        output.status.code(),
        serde_json::from_slice(&output.stdout).unwrap(),
        rows,
    )
}

#[test]
fn fallback_on_an_incomplete_plan_reworks_and_logs_one_coder_row() {
    // Arrange
    let fact = json!({"kind": "model", "value": "sonnet", "source": "issue"});
    let (repo, logs) = repo(json!([fact]));

    // Act
    let (code, report, rows) = gate(&repo, &logs);

    // Assert
    assert_eq!(code, Some(1));
    assert_eq!(report["decision"], "rework");
    assert_eq!(report["fallback"], true);
    assert_eq!(report["offending_facts"], json!([fact]));
    assert_eq!(rows.len(), 1);
    for key in [
        "stage",
        "proposal",
        "field_list",
        "judge_answer",
        "noul",
        "fallback",
        "gate_decision",
        "repo",
        "wording_version",
    ] {
        assert!(rows[0].get(key).is_some(), "missing {key}");
    }
    assert_eq!(rows[0]["stage"], "plan_completeness");
    assert_eq!(rows[0]["judge_answer"], Value::Null);
    assert_eq!(rows[0]["field_list"], json!(["model:sonnet"]));
}

/// `hwo gate plan` against a mocked judge API, logging into `logs`.
fn gate_with_mock(repo: &TempDir, logs: &TempDir, answers: &Value) -> (Option<i32>, Value) {
    use std::io::{Read, Write};
    let payload = json!({"success": true, "errors": [],
        "result": {"answers": answers, "model": "clef-2", "usage": {}}})
    .to_string();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let payload = payload.clone();
    std::thread::spawn(move || {
        while let Ok((mut sock, _)) = listener.accept() {
            let body = payload.as_bytes();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes());
            let _ = sock.write_all(body);
            let mut buf = [0u8; 4096];
            loop {
                match sock.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }
    });
    let output = Command::cargo_bin("hwo")
        .unwrap()
        .current_dir(repo.path())
        .args(["gate", "plan", "--session", ID])
        .env("HWO_API_BASE", format!("http://{addr}"))
        .env("CLOUDFLARE_API_TOKEN", "test-token")
        .env("CLOUDFLARE_ACCOUNT_ID", "test-account")
        .env("HWO_LOG_DIR", logs.path())
        .output()
        .unwrap();
    (
        output.status.code(),
        serde_json::from_slice(&output.stdout).unwrap(),
    )
}

#[test]
fn a_judge_answered_row_carries_margin_and_a_low_margin_still_reworks() {
    // Arrange: mechanical incomplete, judge complete with a sub-threshold margin
    let fact = json!({"kind": "model", "value": "sonnet", "source": "issue"});
    let (repo, logs) = repo(json!([fact]));
    let answers = json!({"facts_traceable": {"type": "noul", "noul": 0.9},
        "completeness": {"type": "choice", "choice": "complete",
            "probabilities": {"complete": 0.54, "incomplete": 0.45}}});

    // Act
    let (code, report) = gate_with_mock(&repo, &logs, &answers);

    // Assert: rework with the numeric margin surfaced, no disagreement
    assert_eq!(code, Some(1));
    assert_eq!(report["decision"], "rework");
    assert_eq!(report["disagreement"], false);
    let margin = report["margin"].as_f64().unwrap();
    assert!((margin - 0.09).abs() < 1e-9);
    let file = fs::read_dir(logs.path()).unwrap().next().unwrap().unwrap();
    let row: Value = serde_json::from_str(
        fs::read_to_string(file.path())
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(row["judge_answer"], "complete");
}

#[test]
fn a_missing_probabilities_row_reports_a_null_margin_and_reworks() {
    // Arrange: mechanical incomplete, judge complete without probabilities
    let fact = json!({"kind": "model", "value": "sonnet", "source": "issue"});
    let (repo, logs) = repo(json!([fact]));
    let answers = json!({"facts_traceable": {"type": "noul", "noul": 0.9},
        "completeness": {"type": "choice", "choice": "complete"}});

    // Act
    let (code, report) = gate_with_mock(&repo, &logs, &answers);

    // Assert: unknown margin never softens, margin key present but null
    assert_eq!(code, Some(1));
    assert_eq!(report["decision"], "rework");
    assert_eq!(report["margin"], Value::Null);
}

#[test]
fn a_mechanical_complete_plan_skips_the_call_and_proceeds() {
    // Arrange: the fact is verbatim in the issue body, so the proposal is `complete`
    let fact = json!({"kind": "model", "value": "zai-coding", "source": "issue"});
    let (repo, logs) = repo(json!([fact]));

    // Act
    let (code, report, rows) = gate(&repo, &logs);

    // Assert: proceed mechanically, no call and no fallback, one log row
    assert_eq!(code, Some(0));
    assert_eq!(report["proposal"], "complete");
    assert_eq!(report["decision"], "proceed");
    assert_eq!(report["answers"], Value::Null);
    assert_eq!(report["fallback"], false);
    assert_eq!(report["disagreement"], false);
    assert!(report.get("margin").is_none());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["stage"], "plan_completeness");
    assert_eq!(rows[0]["proposal"], "complete");
    assert_eq!(rows[0]["gate_decision"], "proceed");
    assert_eq!(rows[0]["judge_answer"], Value::Null);
    assert_eq!(rows[0]["fallback"], false);
    assert!(rows[0]["wording_version"].is_u64());
}

#[test]
fn a_plan_without_external_facts_proceeds() {
    // Arrange
    let (repo, logs) = repo(json!([]));

    // Act
    let (code, report, rows) = gate(&repo, &logs);

    // Assert
    assert_eq!(code, Some(0));
    assert_eq!(report["decision"], "proceed");
    assert_eq!(rows[0]["field_list"], json!([]));
}

#[test]
fn a_fact_verbatim_in_the_task_passes() {
    // Arrange
    let fact = json!({"kind": "model", "value": "sonnet", "source": "issue"});
    let (repo, logs) = repo(json!([fact]));
    let dir = repo.path().join(".git/hwo").join(ID);
    fs::write(dir.join("task.md"), "Switch the default model to sonnet.").unwrap();

    // Act
    let (code, report, _) = gate(&repo, &logs);

    // Assert
    assert_eq!(code, Some(0));
    assert_eq!(report["proposal"], "complete");
    assert_eq!(report["decision"], "proceed");
    assert_eq!(report["offending_facts"], json!([]));
}

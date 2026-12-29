// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

mod common;

use std::fs;

use assert_cmd::Command;
use serde_json::{Value, json};
use tempfile::TempDir;

use common::{ID, gate, gate_with_mock, repo};

fn first_row(logs: &TempDir) -> Value {
    let file = fs::read_dir(logs.path()).unwrap().next().unwrap().unwrap();
    let text = fs::read_to_string(file.path()).unwrap();
    serde_json::from_str(text.lines().next().unwrap()).unwrap()
}

#[test]
fn fallback_on_an_incomplete_plan_reworks_and_logs_one_coder_row() {
    // Arrange: one offending fact and one passing fact
    let fact = json!({"kind": "model", "value": "sonnet", "source": "issue"});
    let passing = json!({"kind": "provider", "value": "zai-coding", "source": "issue"});
    let (repo, logs) = repo(json!([fact, passing]));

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
        "judge_answer",
        "noul",
        "margin",
        "fallback",
        "gate_decision",
        "repo",
        "wording_version",
    ] {
        assert!(rows[0].get(key).is_some(), "missing {key}");
    }
    assert_eq!(rows[0]["stage"], "plan");
    assert_eq!(rows[0]["judge_answer"], Value::Null);
    assert_eq!(rows[0]["session"], ID);
    assert_eq!(rows[0]["facts"], 2);
    assert_eq!(rows[0]["offending"], 1);
    let row = rows[0].to_string();
    assert!(
        !row.contains("sonnet") && !row.contains("zai-coding"),
        "{row}"
    );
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
    let row = first_row(&logs);
    assert_eq!(row["judge_answer"], "complete");
    assert_eq!(row["margin"], report["margin"]);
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
    assert_eq!(first_row(&logs).get("margin"), Some(&Value::Null));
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
    assert_eq!(report["gate"], "plan");
    assert_eq!(report["proposal"], "complete");
    assert_eq!(report["decision"], "proceed");
    assert_eq!(report["answers"], Value::Null);
    assert_eq!(report["fallback"], false);
    assert_eq!(report["disagreement"], false);
    assert!(report.get("margin").is_none());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["stage"], "plan");
    assert_eq!(rows[0]["proposal"], "complete");
    assert_eq!(rows[0]["gate_decision"], "proceed");
    assert_eq!(rows[0]["judge_answer"], Value::Null);
    assert_eq!(rows[0].get("margin"), Some(&Value::Null));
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
    assert_eq!(rows[0]["facts"], 0);
    assert_eq!(rows[0]["offending"], 0);
}

#[test]
fn a_malformed_fact_exits_two_without_a_request() {
    // Arrange: a listener that would hold any connection in its backlog
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());

    for (fact, entry) in [
        (
            json!({"kind": "api", "value": "", "source": "issue"}),
            "external_facts[0].value",
        ),
        (
            json!({"kind": "api", "value": "x", "source": "docs"}),
            "external_facts[0].source",
        ),
        (json!("str"), "external_facts[0]:"),
        (json!(["api", "x", "issue"]), "external_facts[0]:"),
    ] {
        let (repo, logs) = repo(json!([fact]));

        // Act
        let output = Command::cargo_bin("hwo")
            .unwrap()
            .current_dir(repo.path())
            .args(["gate", "plan", "--session", ID])
            .env("HWO_API_BASE", &base)
            .env("CLOUDFLARE_API_TOKEN", "test-token")
            .env("CLOUDFLARE_ACCOUNT_ID", "test-account")
            .env("HWO_LOG_DIR", logs.path())
            .output()
            .unwrap();

        // Assert
        assert_eq!(output.status.code(), Some(2), "{fact}");
        let err: Value = serde_json::from_slice(&output.stderr).unwrap();
        let hint = err["hint"].as_str().unwrap();
        assert!(hint.contains(entry), "{fact}: {hint}");
    }
    let refused = listener.accept().unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::WouldBlock);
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

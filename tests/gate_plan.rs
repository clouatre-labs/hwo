// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

mod common;

use std::fs;

use serde_json::{Value, json};

use common::{ID, gate, gate_with_mock, repo};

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

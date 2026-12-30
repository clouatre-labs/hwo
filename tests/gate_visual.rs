// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

mod common;

use std::fs;
use std::path::PathBuf;
use std::process::Command as Std;

use assert_cmd::Command;
use serde_json::{Value, json};
use tempfile::TempDir;

const ID: &str = "1766100000";
/// PNG signature plus padding: enough for the local MIME sniff.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000";

/// A temp git repo whose session dir holds `issue-11.json` and a plan
/// listing `visual`, plus a log dir.
fn repo(visual: &[&str]) -> (TempDir, PathBuf, TempDir) {
    let tmp = TempDir::new().unwrap();
    let status = Std::new("git")
        .args(["init", "-q"])
        .current_dir(tmp.path())
        .status()
        .unwrap();
    assert!(status.success());
    let dir = tmp.path().join(".git/hwo").join(ID);
    fs::create_dir_all(&dir).unwrap();
    let snapshot = json!({"number": 11, "title": "gate visual", "body": "", "url": "u"});
    fs::write(dir.join("issue-11.json"), snapshot.to_string()).unwrap();
    let plan = json!({
        "session_id": ID, "worktree": "w", "branch": "b", "overview": "o",
        "complexity": "simple", "visual": visual,
    });
    fs::write(dir.join("02-plan.json"), plan.to_string()).unwrap();
    (tmp, dir, TempDir::new().unwrap())
}

/// `hwo gate visual` offline, logging into `logs`.
fn visual(repo: &TempDir, logs: &TempDir) -> Command {
    let mut cmd = Command::cargo_bin("hwo").unwrap();
    cmd.current_dir(repo.path())
        .args(["gate", "visual", "--session", ID])
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
        .env_remove("HWO_MODEL")
        .env("HWO_LOG_DIR", logs.path());
    cmd
}

fn log_rows(logs: &TempDir) -> Vec<Value> {
    let file = fs::read_dir(logs.path()).unwrap().next().unwrap().unwrap();
    fs::read_to_string(file.path())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn missing_credentials_recheck_and_log_one_row() {
    // Arrange
    let (repo, dir, logs) = repo(&["home", "/settings"]);
    fs::write(dir.join("shot-home.png"), PNG).unwrap();
    fs::write(dir.join("shot-settings.png"), PNG).unwrap();

    // Act
    let output = visual(&repo, &logs).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["gate"], "visual");
    assert_eq!(report["decision"], "recheck");
    assert_eq!(report["fallback"], true);
    assert_eq!(report["proposal"], json!(["home", "/settings"]));
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    for key in [
        "stage",
        "timestamp",
        "verdict",
        "noul_max",
        "gate_decision",
        "fallback",
        "issue",
        "repo",
        "wording_version",
    ] {
        assert!(rows[0].get(key).is_some(), "missing {key}");
    }
    assert_eq!(rows[0]["stage"], "visual");
    assert_eq!(rows[0]["session"], ID);
    assert_eq!(rows[0]["verdict"], "recheck");
    assert_eq!(rows[0]["gate_decision"], "recheck");
    assert_eq!(rows[0]["issue"], 11);
    assert_eq!(rows[0]["pages"], 2);
    assert_eq!(rows[0]["flagged"], 0);
    let logged = rows[0]["error"].as_str().unwrap();
    let printed = report["error"].as_str().unwrap();
    for page in ["home", "/settings"] {
        assert!(!logged.contains(page), "{logged}");
        assert!(printed.contains(&format!("{page}: ")), "{printed}");
    }
}

#[test]
fn an_out_of_range_noul_is_no_answer_and_rechecks() {
    // Arrange
    let (repo, dir, logs) = repo(&["home"]);
    fs::write(dir.join("shot-home.png"), PNG).unwrap();
    let base = common::mock_api(&json!({"defect": {"noul": -0.3}}));

    // Act
    let output = visual(&repo, &logs)
        .env("HWO_API_BASE", base)
        .env("CLOUDFLARE_API_TOKEN", "test-token")
        .env("CLOUDFLARE_ACCOUNT_ID", "test-account")
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["decision"], "recheck");
    assert_eq!(report["fallback"], true);
    assert_eq!(report["error"], "home: answer lacks a valid `defect` noul");
}

#[test]
fn a_screenshot_the_api_rejects_exits_two_and_logs_one_row() {
    // Arrange
    let (repo, dir, logs) = repo(&["/settings"]);
    fs::write(dir.join("shot-settings.png"), PNG).unwrap();
    let payload = json!({"success": false, "errors": [{"message": "image is too large"}]});
    let base = common::mock_response("422 Unprocessable Entity", &payload);

    // Act
    let output = visual(&repo, &logs)
        .env("HWO_API_BASE", base)
        .env("CLOUDFLARE_API_TOKEN", "test-token")
        .env("CLOUDFLARE_ACCOUNT_ID", "test-account")
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let err: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(err["error"], "/settings: image is too large (HTTP 422)");
    assert!(err["hint"].as_str().unwrap().contains("recapture"));
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["stage"], "visual");
    assert_eq!(rows[0]["session"], ID);
    assert_eq!(rows[0]["rejected"], "image is too large (HTTP 422)");
    assert_eq!(rows[0]["fallback"], false);
    assert!(!rows[0].to_string().contains("settings"));
}

#[test]
fn missing_screenshot_exits_two_with_a_hint() {
    // Arrange
    let (repo, dir, logs) = repo(&["home", "settings"]);
    fs::write(dir.join("shot-home.png"), PNG).unwrap();

    // Act
    let output = visual(&repo, &logs).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert!(err["error"].as_str().unwrap().contains("shot-settings.png"));
    assert!(err["hint"].as_str().unwrap().contains("re-spawn BUILD"));
}

#[test]
fn empty_visual_passes_without_a_call_or_log_row() {
    // Arrange
    let (repo, _, logs) = repo(&[]);

    // Act
    let output = visual(&repo, &logs).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["decision"], "pass");
    assert_eq!(report["fallback"], false);
    assert!(fs::read_dir(logs.path()).unwrap().next().is_none());
}

#[test]
fn invalid_plan_exits_two_like_every_gate() {
    // Arrange
    let (repo, dir, logs) = repo(&[]);
    fs::write(
        dir.join("02-plan.json"),
        json!({"visual": "home"}).to_string(),
    )
    .unwrap();

    // Act
    let output = visual(&repo, &logs).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(err["error"], "invalid");
    assert!(
        err["hint"]
            .as_str()
            .unwrap()
            .contains("hwo handoff validate plan --session")
    );
}

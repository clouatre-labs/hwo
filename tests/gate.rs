// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

use std::fs;
use std::process::Command as Std;

use assert_cmd::Command;
use serde_json::{Value, json};
use tempfile::TempDir;

const ID: &str = "1766100000";

/// A temp git repo whose session dir holds `issue-7.json`, plus a log dir.
fn repo() -> (TempDir, TempDir) {
    let tmp = TempDir::new().unwrap();
    let status = Std::new("git")
        .args(["init", "-q"])
        .current_dir(tmp.path())
        .status()
        .unwrap();
    assert!(status.success());
    let dir = tmp.path().join(".git/hwo").join(ID);
    fs::create_dir_all(&dir).unwrap();
    let snapshot = json!({"number": 7, "title": "gate tier", "body": "Add it.", "url": "u"});
    fs::write(dir.join("issue-7.json"), snapshot.to_string()).unwrap();
    (tmp, TempDir::new().unwrap())
}

/// `hwo gate tier` offline, logging into `logs`.
fn tier(repo: &TempDir, logs: &TempDir, args: &[&str]) -> Command {
    let mut cmd = Command::cargo_bin("hwo").unwrap();
    cmd.current_dir(repo.path())
        .args(["gate", "tier", "--session", ID])
        .args(args)
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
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
fn missing_credentials_fall_back_and_log_one_coder_row() {
    // Arrange
    let (repo, logs) = repo();
    let args = [
        "--proposed",
        "medium",
        "--files",
        "3",
        "--lines",
        "40",
        "--issue",
        "7",
    ];

    // Act
    let output = tier(&repo, &logs, &args).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["gate"], "tier");
    assert_eq!(report["decision"], "confirm");
    assert_eq!(report["tier"], "medium");
    assert_eq!(report["fallback"], true);
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    for key in [
        "stage",
        "timestamp",
        "ts",
        "issue",
        "tier",
        "proposed_tier",
        "confidence",
        "margin",
        "probabilities",
        "gate_decision",
        "fallback",
        "judge_skipped",
        "repo",
        "wording_version",
    ] {
        assert!(rows[0].get(key).is_some(), "missing {key}");
    }
    assert_eq!(rows[0]["stage"], "tier");
    assert_eq!(rows[0]["issue"], 7);
}

#[test]
fn confirm_streak_skips_the_judge() {
    // Arrange
    let (repo, logs) = repo();
    let host = gethostname::gethostname().to_string_lossy().into_owned();
    let host = host.split('.').next().unwrap().to_string();
    let row = json!({"stage": "tier", "gate_decision": "confirm", "fallback": false}).to_string();
    let log = format!("{}\n", [row.as_str(); 20].join("\n"));
    fs::write(logs.path().join(format!("{host}.jsonl")), log).unwrap();

    // Act
    let output = tier(
        &repo,
        &logs,
        &["--proposed", "simple", "--files", "1", "--lines", "5"],
    )
    .output()
    .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["judge_skipped"], true);
    assert_eq!(report["fallback"], false);
    assert_eq!(log_rows(&logs).len(), 21);
}

#[test]
fn missing_snapshot_exits_two_with_gh_hint() {
    // Arrange
    let (repo, logs) = repo();

    // Act
    let output = tier(
        &repo,
        &logs,
        &[
            "--proposed",
            "simple",
            "--files",
            "1",
            "--lines",
            "5",
            "--issue",
            "9",
        ],
    )
    .output()
    .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert!(err["hint"].as_str().unwrap().contains("gh issue view 9"));
}

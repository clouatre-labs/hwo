// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

use std::fs;
use std::path::Path;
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

/// `hwo gate tier` from an explicit cwd, offline, logging into `logs`.
fn tier_in(cwd: &Path, logs: &TempDir, args: &[&str]) -> Command {
    let mut cmd = Command::cargo_bin("hwo").unwrap();
    cmd.current_dir(cwd)
        .args(["gate", "tier"])
        .args(args)
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
        .env("HWO_LOG_DIR", logs.path());
    cmd
}

#[test]
fn gate_with_explicit_session_resolves_from_a_git_dir_cwd() {
    // Arrange: the session dir itself, deep inside `.git` where `--show-toplevel` fails
    let (repo, logs) = repo();
    let cwd = repo.path().join(".git/hwo").join(ID);
    let args = [
        "--session",
        ID,
        "--proposed",
        "full",
        "--files",
        "3",
        "--lines",
        "40",
        "--issue",
        "7",
    ];

    // Act
    let output = tier_in(&cwd, &logs, &args).output().unwrap();

    // Assert: the session's own metadata resolves the repo; the gate runs and logs
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["gate"], "tier");
    assert_eq!(report["decision"], "confirm");
    assert_eq!(report["tier"], "full");
    assert_eq!(log_rows(&logs).len(), 1);
}

#[test]
fn gate_without_session_from_a_git_dir_cwd_names_the_cause() {
    // Arrange: `.git` is not a worktree and no `--session` is given
    let (repo, logs) = repo();
    let cwd = repo.path().join(".git");
    let args = [
        "--proposed",
        "full",
        "--files",
        "3",
        "--lines",
        "40",
        "--issue",
        "7",
    ];

    // Act
    let output = tier_in(&cwd, &logs, &args).output().unwrap();

    // Assert: exit 2, the cause is the cwd (not git), and the hint offers --session
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let err: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert!(
        err["error"]
            .as_str()
            .unwrap()
            .contains("not inside .worktrees"),
        "{err}"
    );
    assert!(err["hint"].as_str().unwrap().contains("--session"), "{err}");
}

#[test]
fn missing_credentials_fall_back_and_log_one_coder_row() {
    // Arrange: under the ceiling, so the gate still calls and falls back
    let (repo, logs) = repo();
    let args = [
        "--proposed",
        "full",
        "--files",
        "1",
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
    assert_eq!(report["tier"], "full");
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
        "noul",
        "gate_decision",
        "fallback",
        "repo",
        "wording_version",
    ] {
        assert!(rows[0].get(key).is_some(), "missing {key}");
    }
    assert_eq!(rows[0]["stage"], "tier");
    assert_eq!(rows[0]["issue"], 7);
    assert_eq!(rows[0]["files"], 1);
    assert_eq!(rows[0]["lines"], 40);
    assert_eq!(rows[0]["model"], "clef-2");
    let error = rows[0]["error"].as_str().unwrap();
    assert!(error.contains("CLOUDFLARE_API_TOKEN"), "{error}");
}

/// `hwo gate tier` where the mechanical ceiling forces `full`.
fn tier_ceiling(repo: &TempDir, logs: &TempDir) -> Command {
    tier(
        repo,
        logs,
        &[
            "--proposed",
            "simple",
            "--files",
            "2",
            "--lines",
            "10",
            "--issue",
            "7",
        ],
    )
}

#[test]
fn a_mechanical_ceiling_skips_the_call_and_escalates() {
    // Arrange
    let (repo, logs) = repo();

    // Act
    let output = tier_ceiling(&repo, &logs).output().unwrap();

    // Assert: the decision is mechanical, no call and no fallback, one log row
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["gate"], "tier");
    assert_eq!(report["decision"], "escalate");
    assert_eq!(report["tier"], "full");
    assert_eq!(report["answers"], Value::Null);
    assert_eq!(report["fallback"], false);
    assert_eq!(report["disagreement"], true);
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["stage"], "tier");
    assert_eq!(rows[0]["tier"], "full");
    assert_eq!(rows[0]["files"], 2);
    assert_eq!(rows[0]["lines"], 10);
    assert_eq!(rows[0]["gate_decision"], "escalate");
    assert_eq!(rows[0]["noul"], Value::Null);
    assert_eq!(rows[0]["fallback"], false);
    assert!(rows[0]["wording_version"].is_u64());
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

/// `hwo gate premise` offline on a scout handoff with these verdicts.
fn premise(repo: &TempDir, logs: &TempDir, need: &str, now: &str) -> Command {
    let scout = json!({
        "recommendation": "r", "conventions": [], "file_structure_summary": "f",
        "premise": {
            "need": {"verdict": need, "outcome": "o", "evidence": ["a.rs:1"], "consumer": "c"},
            "now": {"verdict": now, "preconditions": []},
        },
        "existing_coverage": [],
    });
    let dir = repo.path().join(".git/hwo").join(ID);
    fs::write(dir.join("01a-research-scout.json"), scout.to_string()).unwrap();
    let mut cmd = Command::cargo_bin("hwo").unwrap();
    cmd.current_dir(repo.path())
        .args(["gate", "premise", "--session", ID])
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
        .env_remove("HWO_MODEL")
        .env("HWO_LOG_DIR", logs.path());
    cmd
}

#[test]
fn premise_fallback_lets_a_falsified_scout_stop() {
    // Arrange
    let (repo, logs) = repo();

    // Act
    let output = premise(&repo, &logs, "falsified", "ready")
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["gate"], "premise");
    assert_eq!(report["decision"], "stop");
    assert_eq!(report["verdict"], "falsified");
    assert_eq!(report["fallback"], true);
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    for (key, value) in [
        ("stage", json!("premise")),
        ("gate_decision", json!("stop")),
        ("fallback", json!(true)),
        ("verdict", json!("falsified")),
        ("consistent", Value::Null),
        ("issue", json!(7)),
    ] {
        assert_eq!(rows[0][key], value, "{key}");
    }
    assert!(rows[0]["repo"].is_string());
}

#[test]
fn premise_fallback_proceeds_on_a_sound_scout() {
    // Arrange
    let (repo, logs) = repo();

    // Act
    let output = premise(&repo, &logs, "sound", "ready").output().unwrap();

    // Assert: the verdict stands, no call and no fallback, one log row
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["gate"], "premise");
    assert_eq!(report["decision"], "proceed");
    assert_eq!(report["verdict"], "sound");
    assert_eq!(report["answers"], Value::Null);
    assert_eq!(report["fallback"], false);
    assert!(report.get("disagreement").is_none());
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["stage"], "premise");
    assert_eq!(rows[0]["verdict"], "sound");
    assert_eq!(rows[0]["gate_decision"], "proceed");
    assert_eq!(rows[0]["consistent"], Value::Null);
    assert_eq!(rows[0]["fallback"], false);
    assert!(rows[0]["wording_version"].is_u64());
}

#[test]
fn a_diverges_scout_skips_the_call_and_proceeds() {
    // Arrange
    let (repo, logs) = repo();

    // Act
    let output = premise(&repo, &logs, "diverges", "ready").output().unwrap();

    // Assert: the verdict stands, no call and no fallback, one log row
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["gate"], "premise");
    assert_eq!(report["decision"], "proceed");
    assert_eq!(report["verdict"], "diverges");
    assert_eq!(report["answers"], Value::Null);
    assert_eq!(report["fallback"], false);
    assert!(report.get("disagreement").is_none());
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["stage"], "premise");
    assert_eq!(rows[0]["verdict"], "diverges");
    assert_eq!(rows[0]["gate_decision"], "proceed");
    assert_eq!(rows[0]["consistent"], Value::Null);
    assert_eq!(rows[0]["fallback"], false);
    assert!(rows[0]["wording_version"].is_u64());
}

#[test]
fn premise_unknown_verdict_string_exits_two_naming_the_field() {
    // Arrange
    let (repo, logs) = repo();
    let dir = repo.path().join(".git/hwo").join(ID);
    fs::write(
        dir.join("01a-research-scout.json"),
        json!({
            "recommendation": "r", "conventions": [], "file_structure_summary": "f",
            "premise": {
                "need": {"verdict": "proceed", "outcome": "o", "evidence": ["a.rs:1"], "consumer": "c"},
                "now": {"verdict": "ready", "preconditions": []},
            },
            "existing_coverage": [],
        })
        .to_string(),
    )
    .unwrap();
    let mut cmd = Command::cargo_bin("hwo").unwrap();
    cmd.current_dir(repo.path())
        .args(["gate", "premise", "--session", ID])
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
        .env_remove("HWO_MODEL")
        .env("HWO_LOG_DIR", logs.path());

    // Act
    let output = cmd.output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(err["error"], "invalid");
    let hint = err["hint"].as_str().unwrap();
    assert!(hint.contains("premise.need.verdict"), "{hint}");
}

#[test]
fn premise_without_scout_exits_two_with_respawn_hint() {
    // Arrange
    let (repo, logs) = repo();
    let mut cmd = premise(&repo, &logs, "sound", "ready");
    fs::remove_file(
        repo.path()
            .join(".git/hwo")
            .join(ID)
            .join("01a-research-scout.json"),
    )
    .unwrap();

    // Act
    let output = cmd.output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(err["error"], "missing");
    assert!(err["hint"].as_str().unwrap().contains("coder-scout"));
}

#[test]
fn unknown_model_exits_two_in_any_gate() {
    // Arrange
    let (repo, logs) = repo();

    // Act
    let by_env = premise(&repo, &logs, "falsified", "ready")
        .env("HWO_MODEL", "gpt")
        .output()
        .unwrap();
    let by_flag = tier(
        &repo,
        &logs,
        &[
            "--proposed",
            "simple",
            "--files",
            "1",
            "--lines",
            "5",
            "--model",
            "gpt",
        ],
    )
    .output()
    .unwrap();

    // Assert: both name the valid models (the flag through clap, as `judge --model`)
    for output in [by_env, by_flag] {
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("clef-2"));
    }
    assert!(fs::read_dir(logs.path()).unwrap().next().is_none());
}

/// `hwo gate citation` offline over `claims`, logging into `logs`.
fn citation(repo: &TempDir, logs: &TempDir, claims: &Value) -> Command {
    let file = repo.path().join("claims.json");
    fs::write(&file, claims.to_string()).unwrap();
    let mut cmd = Command::cargo_bin("hwo").unwrap();
    cmd.current_dir(repo.path())
        .args(["gate", "citation", "--session", ID, "--claims"])
        .arg(&file)
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
        .env_remove("HWO_MODEL")
        .env("HWO_LOG_DIR", logs.path());
    cmd
}

#[test]
fn citation_fallback_keeps_a_mechanical_fail_and_logs_one_row() {
    // Arrange
    let (repo, logs) = repo();
    let tree = repo.path().join(".worktrees").join(ID);
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("srca.rs"), "l1\nl2\nl3\n").unwrap();
    fs::write(
        tree.join("srcb.rs"),
        (1..=9).map(|n| format!("l{n}\n")).collect::<String>(),
    )
    .unwrap();
    let claims = json!({"claims": [
        {"anchor": "srca.rs:3", "claim": "a", "verified": true},
        {"anchor": "srcb.rs:9", "claim": "b", "verified": false},
    ]});

    // Act
    let output = citation(&repo, &logs, &claims).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["gate"], "citation");
    assert_eq!(report["verdict"], "fail");
    assert_eq!(report["fallback"], true);
    assert_eq!(report["disagreements"], json!([]));
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    for key in ["stage", "timestamp", "issue", "verdict", "fallback", "repo"] {
        assert!(rows[0].get(key).is_some(), "missing {key}");
    }
    assert_eq!(rows[0]["stage"], "citation");
    assert_eq!(rows[0]["issue"], 7);
    assert_eq!(rows[0]["verdict"], "fail");
    assert_eq!(rows[0]["disagreements"], json!([]));
    assert!(rows[0].get("gate_decision").is_none());
}

#[test]
fn citation_fails_on_rejected_anchors_without_sending_them() {
    // Arrange
    let (repo, logs) = repo();
    let claims = json!({"claims": [
        {"anchor": "../../etc/hosts:1", "claim": "a", "verified": true},
        {"anchor": "README.md", "claim": "b", "verified": true},
    ]});

    // Act
    let output = citation(&repo, &logs, &claims).output().unwrap();

    // Assert: nothing was sent, so no call and no fallback; a rejected anchor fails
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["fallback"], false);
    assert_eq!(report["decision"], "fail");
    let rejected = report["rejected_anchors"].as_array().unwrap();
    assert_eq!(rejected[0]["reason"], "outside the worktree");
    assert_eq!(rejected[1]["anchor"], "README.md");
}

#[test]
fn citation_rejects_missing_and_out_of_range_anchors_without_sending_them() {
    // Arrange
    let (repo, logs) = repo();
    let tree = repo.path().join(".worktrees").join(ID);
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("README.md"), "l1\n").unwrap();
    let claims = json!({"claims": [
        {"anchor": "gone.rs:1", "claim": "a", "verified": true},
        {"anchor": "README.md:9999", "claim": "b", "verified": true},
    ]});

    // Act
    let output = citation(&repo, &logs, &claims).output().unwrap();

    // Assert: nothing was sent, so no call and no fallback; each unreadable anchor fails
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["fallback"], false);
    assert_eq!(report["decision"], "fail");
    let rejected = report["rejected_anchors"].as_array().unwrap();
    assert_eq!(rejected[0]["reason"], "missing file");
    assert_eq!(rejected[1]["reason"], "start line past end of file");
}

#[test]
fn citation_malformed_claims_exit_two_with_shape_hint() {
    // Arrange
    let (repo, logs) = repo();

    // Act
    let output = citation(&repo, &logs, &json!({"claims": [{"anchor": "a.rs:1"}]}))
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert!(err["hint"].as_str().unwrap().contains("\"verified\""));
}

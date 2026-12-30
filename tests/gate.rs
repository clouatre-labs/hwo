// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

mod common;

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
    assert_eq!(rows[0]["session"], ID);
    assert_eq!(rows[0]["issue"], 7);
    assert_eq!(rows[0]["files"], 1);
    assert_eq!(rows[0]["lines"], 40);
    assert_eq!(rows[0]["model"], "clef-2");
    let error = rows[0]["error"].as_str().unwrap();
    assert!(error.contains("CLOUDFLARE_API_TOKEN"), "{error}");
    // Assert: no usage on a fallback row, the key is absent, never null
    assert!(rows[0].get("input_tokens").is_none());
}

#[test]
fn a_fallback_under_the_ceiling_keeps_a_simple_proposal() {
    // Arrange
    let (repo, logs) = repo();
    let args = ["--proposed", "simple", "--files", "1", "--lines", "40"];

    // Act
    let output = tier(&repo, &logs, &args).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["decision"], "confirm");
    assert_eq!(report["tier"], "simple");
    assert_eq!(report["fallback"], true);
}

#[test]
fn a_request_the_api_rejects_keeps_the_tier_proposal() {
    // Arrange
    let (repo, logs) = repo();
    let args = ["--proposed", "simple", "--files", "1", "--lines", "40"];
    let payload = json!({"success": false, "errors": [{"message": "too many tokens"}]});
    let base = common::mock_response("413 Payload Too Large", &payload);

    // Act
    let output = tier(&repo, &logs, &args)
        .env("HWO_API_BASE", base)
        .env("CLOUDFLARE_API_TOKEN", "test-token")
        .env("CLOUDFLARE_ACCOUNT_ID", "test-account")
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["tier"], "simple");
    assert_eq!(report["fallback"], true);
    assert_eq!(report["error"], "too many tokens (HTTP 413)");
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
    // Assert: a skipped call carries no usage, the key is absent, never null
    assert!(rows[0].get("input_tokens").is_none());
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
fn a_falsified_scout_follows_the_work_left_noul() {
    // Arrange: noul, exit, decision, verdict, fallback, logged `work_left`
    let cases = [
        (0.9, 0, "proceed", "diverges", false, json!(0.9)),
        (0.5, 1, "recheck", "falsified", false, json!(0.5)),
        (0.1, 1, "close", "falsified", false, json!(0.1)),
        (1.5, 1, "recheck", "falsified", true, Value::Null),
    ];

    for (noul, exit, decision, verdict, fallback, work_left) in cases {
        let (repo, logs) = repo();
        let base = common::mock_api(&json!({"work_left": {"noul": noul}}));

        // Act
        let output = premise(&repo, &logs, "falsified", "ready")
            .env("HWO_API_BASE", base)
            .env("CLOUDFLARE_API_TOKEN", "test-token")
            .env("CLOUDFLARE_ACCOUNT_ID", "test-account")
            .output()
            .unwrap();

        // Assert
        assert_eq!(output.status.code(), Some(exit), "{noul}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["decision"], decision, "{noul}");
        assert_eq!(report["verdict"], verdict, "{noul}");
        assert_eq!(report["fallback"], fallback, "{noul}");
        let rows = log_rows(&logs);
        assert_eq!(rows[0]["work_left"], work_left, "{noul}");
        assert_eq!(rows[0]["wording_version"], 5, "{noul}");
    }
}

#[test]
fn premise_fallback_rechecks_a_falsified_scout() {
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
    assert_eq!(report["decision"], "recheck");
    assert_eq!(report["verdict"], "falsified");
    assert_eq!(report["fallback"], true);
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    for (key, value) in [
        ("stage", json!("premise")),
        ("session", json!(ID)),
        ("gate_decision", json!("recheck")),
        ("fallback", json!(true)),
        ("verdict", json!("falsified")),
        ("work_left", Value::Null),
        ("issue", json!(7)),
    ] {
        assert_eq!(rows[0][key], value, "{key}");
    }
    assert!(rows[0]["repo"].is_string());
}

#[test]
fn a_blocked_scout_stops_without_a_request() {
    // Arrange: a listener that would hold any connection in its backlog
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());

    for need in ["sound", "falsified"] {
        for credentials in [true, false] {
            let (repo, logs) = repo();
            let mut cmd = premise(&repo, &logs, need, "blocked");
            cmd.env("HWO_API_BASE", &base);
            if credentials {
                cmd.env("CLOUDFLARE_API_TOKEN", "test-token")
                    .env("CLOUDFLARE_ACCOUNT_ID", "test-account");
            }

            // Act
            let output = cmd.output().unwrap();

            // Assert
            let case = format!("{need}, credentials {credentials}");
            assert_eq!(output.status.code(), Some(1), "{case}");
            let report: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(report["decision"], "stop", "{case}");
            assert_eq!(report["verdict"], "blocked", "{case}");
            assert_eq!(report["fallback"], false, "{case}");
        }
    }
    let refused = listener.accept().unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::WouldBlock);
}

#[test]
fn a_sound_scout_skips_the_call_and_proceeds() {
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
    assert_eq!(rows[0]["work_left"], Value::Null);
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
    assert_eq!(rows[0]["work_left"], Value::Null);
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

    // Assert: both name a valid model
    for output in [by_env, by_flag] {
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("clef-2"));
    }
    assert!(fs::read_dir(logs.path()).unwrap().next().is_none());
}

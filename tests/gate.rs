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

/// `hwo gate <sub>` offline, logging into `logs`.
fn gate_cmd(repo: &TempDir, logs: &TempDir, sub: &str, args: &[&str]) -> Command {
    let mut cmd = Command::cargo_bin("hwo").unwrap();
    cmd.current_dir(repo.path())
        .args(["gate", sub, "--session", ID])
        .args(args)
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
        .env("HWO_LOG_DIR", logs.path());
    cmd
}

/// `hwo gate tier` offline, logging into `logs`.
fn tier(repo: &TempDir, logs: &TempDir, args: &[&str]) -> Command {
    gate_cmd(repo, logs, "tier", args)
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
        "judge_skipped",
        "repo",
        "wording_version",
    ] {
        assert!(rows[0].get(key).is_some(), "missing {key}");
    }
    assert_eq!(rows[0]["stage"], "tier");
    assert_eq!(rows[0]["issue"], 7);
    assert_eq!(rows[0]["model"], "clef-2");
    let error = rows[0]["error"].as_str().unwrap();
    assert!(error.contains("CLOUDFLARE_API_TOKEN"), "{error}");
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
        &["--proposed", "full", "--files", "1", "--lines", "5"],
    )
    .output()
    .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["judge_skipped"], true);
    assert_eq!(report["fallback"], false);
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 21);
    assert!(rows[20]["model"].is_string());
    assert!(rows[20].get("error").is_none());
}

#[test]
fn confirm_streak_never_skips_simple() {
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
    assert_eq!(report["judge_skipped"], false);
    assert_eq!(report["fallback"], true);
}

#[test]
fn streak_reads_only_the_end_of_a_large_log() {
    // Arrange: 1 MiB of older rows, then 20 confirms
    let (repo, logs) = repo();
    let host = gethostname::gethostname().to_string_lossy().into_owned();
    let host = host.split('.').next().unwrap().to_string();
    let old = json!({"stage": "tier", "gate_decision": "promote", "pad": "x".repeat(1000)});
    let row = json!({"stage": "tier", "gate_decision": "confirm", "fallback": false});
    let mut log = format!("{old}\n").repeat(1024);
    log.push_str(&format!("{row}\n").repeat(20));
    fs::write(logs.path().join(format!("{host}.jsonl")), log).unwrap();

    // Act
    let output = tier(
        &repo,
        &logs,
        &["--proposed", "medium", "--files", "3", "--lines", "80"],
    )
    .output()
    .unwrap();

    // Assert
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["judge_skipped"], true);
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
        ("direction", Value::Null),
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

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["decision"], "proceed");
    assert_eq!(report["fallback"], true);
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
    let by_env = premise(&repo, &logs, "sound", "ready")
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
    let claims = json!({"claims": [
        {"anchor": "src/a.rs:3", "claim": "a", "verified": true},
        {"anchor": "src/b.rs:9", "claim": "b", "verified": false},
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

#[test]
fn guard_floor_triggers_without_credentials_and_fallback_fails_safe() {
    // Arrange
    let (repo, logs) = repo();
    let dir = repo.path().join(".git/hwo").join(ID);
    fs::write(
        dir.join("01a-research-scout.json"),
        json!({
            "recommendation": "Use auth token",
            "conventions": [],
            "file_structure_summary": "s",
            "relevant_files": [{"path": "src/auth.rs", "line_range": "1-10", "role": "auth"}],
            "premise": {
                "need": {"verdict": "sound", "outcome": "o", "evidence": ["a.rs:1"], "consumer": "c"},
                "now": {"verdict": "ready", "preconditions": ["ok: verified"]}
            }
        })
        .to_string(),
    )
    .unwrap();

    // Act: floor fires without calling Clef
    let output = gate_cmd(&repo, &logs, "guard", &[]).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["gate"], "guard");
    assert_eq!(report["run_guard"], true);
    assert_eq!(report["fallback"], false);
    assert_eq!(report["floor_reasons"], json!(["high_risk_surface"]));

    // Act: clean scout without credentials falls back fail-safe to run_guard
    fs::write(
        dir.join("01a-research-scout.json"),
        json!({
            "recommendation": "Update util",
            "conventions": [],
            "file_structure_summary": "s",
            "relevant_files": [{"path": "src/util.rs", "line_range": "1-10", "role": "util"}],
            "premise": {
                "need": {"verdict": "sound", "outcome": "o", "evidence": ["a.rs:1"], "consumer": "c"},
                "now": {"verdict": "ready", "preconditions": ["ok: verified"]}
            }
        })
        .to_string(),
    )
    .unwrap();
    let output = gate_cmd(&repo, &logs, "guard", &[]).output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["run_guard"], true);
    assert_eq!(report["fallback"], true);
}

#[test]
fn check_floor_triggers_on_furet_and_fallback_fails_safe() {
    // Arrange
    let (repo, logs) = repo();
    let dir = repo.path().join(".git/hwo").join(ID);
    fs::write(
        dir.join("02-plan.json"),
        json!({
            "session_id": ID,
            "worktree": repo.path().display().to_string(),
            "branch": "feat/x",
            "overview": "o",
            "external_facts": [],
            "line_budget": {"total_max": 100}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        dir.join("03-build.json"),
        json!({
            "summary": "s",
            "files_changed": ["src/util.rs"],
            "test_results": {"passed": 2, "failed": 0, "skipped": 0}
        })
        .to_string(),
    )
    .unwrap();
    let furet_path = dir.join("furet-review.json");
    fs::write(
        &furet_path,
        json!({"verdict": "request_changes", "findings": [{"rule_id": "sec/x"}]}).to_string(),
    )
    .unwrap();

    // Act: furet findings trigger floor without Clef
    let output = gate_cmd(
        &repo,
        &logs,
        "check",
        &["--furet", furet_path.to_str().unwrap(), "--lines", "20"],
    )
    .output()
    .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["gate"], "check");
    assert_eq!(report["run_check"], true);
    assert_eq!(report["fallback"], false);
    assert_eq!(report["floor_reasons"], json!(["furet_findings"]));

    // Act: clean furet without credentials falls back fail-safe to run_check
    fs::write(
        &furet_path,
        json!({"verdict": "approve", "findings": []}).to_string(),
    )
    .unwrap();
    let output = gate_cmd(
        &repo,
        &logs,
        "check",
        &["--furet", furet_path.to_str().unwrap(), "--lines", "20"],
    )
    .output()
    .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["run_check"], true);
    assert_eq!(report["fallback"], true);
}

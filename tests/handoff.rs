// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

use std::fs;
use std::path::PathBuf;
use std::process::Command as Std;

use assert_cmd::Command;
use serde_json::Value;
use tempfile::TempDir;

const ID: &str = "1766100000";

/// A temp git repo with an empty session dir; returns (repo, session dir).
fn repo() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let status = Std::new("git")
        .args(["init", "-q"])
        .current_dir(tmp.path())
        .status()
        .unwrap();
    assert!(status.success());
    let dir = tmp.path().join(".git/hwo").join(ID);
    fs::create_dir_all(&dir).unwrap();
    (tmp, dir.canonicalize().unwrap())
}

fn hwo(repo: &TempDir, args: &[&str]) -> Command {
    let mut cmd = Command::cargo_bin("hwo").unwrap();
    cmd.current_dir(repo.path()).args(args);
    cmd
}

fn stderr_json(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stderr).unwrap()
}

#[test]
fn write_stores_the_input_compact_with_order_nulls_and_normalized_verdict() {
    // Arrange
    let (repo, dir) = repo();
    let body = "{\n  \"zeta\": {\"k\": [1, 2]},\n  \"verdict\": \"PASS WITH NOTES\",\n  \"pr_url\": null,\n  \"notes\": \"n\",\n  \"issues\": []\n}\n";

    // Act
    let output = hwo(&repo, &["handoff", "write", "check", "--session", ID])
        .write_stdin(body)
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let path = dir.join("04-validation.json");
    assert_eq!(report["stage"], "check");
    assert_eq!(
        PathBuf::from(report["path"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        path
    );
    let written = fs::read_to_string(&path).unwrap();
    assert_eq!(
        written,
        r#"{"zeta":{"k":[1,2]},"verdict":"pass_with_notes","pr_url":null,"notes":"n","issues":[]}"#
    );
    let check = hwo(&repo, &["handoff", "check", "check", "--session", ID])
        .output()
        .unwrap();
    assert_eq!(check.status.code(), Some(0));
}

#[test]
fn write_rejects_invalid_body_naming_every_field_and_the_rerun() {
    // Arrange
    let (repo, dir) = repo();

    // Act
    let output = hwo(&repo, &["handoff", "write", "build", "--session", ID])
        .write_stdin(r#"{"summary": 3, "files_changed": []}"#)
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err = stderr_json(&output);
    assert_eq!(err["error"], "invalid");
    assert_eq!(
        err["hint"],
        format!(
            "summary: expected string, got integer; fix it and rerun `hwo handoff write build --session {ID}`"
        )
    );
    assert!(!dir.join("03-build.json").exists());
}

#[test]
fn check_invalid_file_hint_names_the_file_and_every_field() {
    // Arrange
    let (repo, dir) = repo();
    let path = dir.join("01b-research-guard.json");
    fs::write(
        &path,
        r#"{"recommendation":"a","risk_analysis":{},"warnings":[],"issue_risk":{}}"#,
    )
    .unwrap();

    // Act
    let output = hwo(&repo, &["handoff", "check", "guard", "--session", ID])
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let hint = stderr_json(&output)["hint"].as_str().unwrap().to_string();
    assert!(hint.contains("01b-research-guard.json: "), "{hint}");
    assert!(
        hint.contains(
            "issue_risk.outcome_alternative: missing; risk_analysis: expected array, got object"
        ),
        "{hint}"
    );
    assert!(hint.ends_with(&format!("--session {ID}`")), "{hint}");
}

#[test]
fn check_missing_file_hints_to_respawn_author() {
    // Arrange
    let (repo, _dir) = repo();

    // Act
    let output = hwo(&repo, &["handoff", "check", "scout", "--session", ID])
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err = stderr_json(&output);
    assert_eq!(err["error"], "missing");
    assert!(
        err["hint"]
            .as_str()
            .unwrap()
            .contains("re-spawn coder-scout"),
        "{err}"
    );
}

#[test]
fn check_unknown_session_exits_two() {
    // Arrange
    let (repo, _dir) = repo();

    // Act
    let output = hwo(&repo, &["handoff", "check", "plan", "--session", "42"])
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr_json(&output)["error"]
            .as_str()
            .unwrap()
            .contains("unknown session")
    );
}

#[test]
fn schema_prints_one_draft_2020_12_document() {
    // Arrange
    let (repo, _dir) = repo();

    // Act
    let output = hwo(&repo, &["handoff", "schema", "progress"])
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1);
    let schema: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        schema["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    assert!(
        schema["required"]
            .as_array()
            .unwrap()
            .contains(&Value::from("relay_ready"))
    );
}

#[test]
fn check_infers_session_from_worktree_cwd() {
    // Arrange
    let (repo, dir) = repo();
    fs::write(dir.join("03-build.json"), r#"{"summary":"s"}"#).unwrap();
    let cwd = repo.path().join(".worktrees").join(ID);
    fs::create_dir_all(&cwd).unwrap();

    // Act
    let output = Command::cargo_bin("hwo")
        .unwrap()
        .current_dir(&cwd)
        .args(["handoff", "check", "build"])
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0), "{output:?}");
}

#[test]
fn non_numeric_session_id_exits_two() {
    // Arrange
    let (repo, _dir) = repo();

    // Act
    let output = hwo(&repo, &["handoff", "check", "plan", "--session", "../x"])
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}

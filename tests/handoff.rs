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
fn write_stores_compact_body_with_unknown_fields() {
    // Arrange
    let (repo, dir) = repo();
    let body = "{\n  \"summary\": \"done\",\n  \"extra\": {\"k\": [1, 2]}\n}";

    // Act
    let output = hwo(&repo, &["handoff", "write", "build", "--session", ID])
        .write_stdin(body)
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let path = dir.join("03-build.json");
    assert_eq!(report["stage"], "build");
    assert_eq!(
        PathBuf::from(report["path"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        path
    );
    let written = fs::read_to_string(&path).unwrap();
    assert_eq!(written, r#"{"extra":{"k":[1,2]},"summary":"done"}"#);
    let check = hwo(&repo, &["handoff", "check", "build", "--session", ID])
        .output()
        .unwrap();
    assert_eq!(check.status.code(), Some(0));
}

#[test]
fn write_rejects_invalid_body_naming_the_field() {
    // Arrange
    let (repo, dir) = repo();

    // Act
    let output = hwo(&repo, &["handoff", "write", "build", "--session", ID])
        .write_stdin(r#"{"summary": 3}"#)
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err = stderr_json(&output);
    assert_eq!(err["error"], "invalid");
    assert!(err["hint"].as_str().unwrap().contains("`summary`"), "{err}");
    assert!(!dir.join("03-build.json").exists());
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

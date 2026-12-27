// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

use std::fs;
use std::path::PathBuf;
use std::process::Command as Std;

use assert_cmd::Command;
use serde_json::Value;
use tempfile::TempDir;

const ID: &str = "1766100000";

/// A temp git repo with an empty session dir, plus a log dir; returns
/// (repo, logs, session dir).
fn repo() -> (TempDir, TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let status = Std::new("git")
        .args(["init", "-q"])
        .current_dir(tmp.path())
        .status()
        .unwrap();
    assert!(status.success());
    let dir = tmp.path().join(".git/hwo").join(ID);
    fs::create_dir_all(&dir).unwrap();
    (tmp, TempDir::new().unwrap(), dir.canonicalize().unwrap())
}

fn hwo(repo: &TempDir, logs: &TempDir, args: &[&str]) -> Command {
    let mut cmd = Command::cargo_bin("hwo").unwrap();
    cmd.current_dir(repo.path())
        .args(args)
        .env("HWO_LOG_DIR", logs.path());
    cmd
}

fn stderr_json(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stderr).unwrap()
}

/// Every row appended to `logs`' one jsonl file, in order.
fn log_rows(logs: &TempDir) -> Vec<Value> {
    let file = fs::read_dir(logs.path()).unwrap().next().unwrap().unwrap();
    fs::read_to_string(file.path())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn fields(row: &Value) -> Vec<String> {
    let mut fields: Vec<String> = row["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    fields.sort();
    fields
}

#[test]
fn write_stores_the_input_compact_with_order_nulls_and_normalized_verdict() {
    // Arrange
    let (repo, logs, dir) = repo();
    let body = "{\n  \"zeta\": {\"k\": [1, 2]},\n  \"verdict\": \"PASS WITH NOTES\",\n  \"pr_url\": null,\n  \"notes\": \"n\",\n  \"issues\": []\n}\n";

    // Act
    let output = hwo(
        &repo,
        &logs,
        &["handoff", "write", "check", "--session", ID],
    )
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
    let check = hwo(
        &repo,
        &logs,
        &["handoff", "check", "check", "--session", ID],
    )
    .output()
    .unwrap();
    assert_eq!(check.status.code(), Some(0));

    // One row for the write, one for the check, both ok with no failing field.
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert_eq!(row["stage"], "handoff");
        assert_eq!(row["session"], ID);
        assert_eq!(row["handoff"], "check");
        assert_eq!(row["ok"], true);
        assert_eq!(fields(row), Vec::<String>::new());
    }
}

#[test]
fn write_rejects_invalid_body_naming_every_field_and_the_rerun() {
    // Arrange
    let (repo, logs, dir) = repo();

    // Act
    let output = hwo(
        &repo,
        &logs,
        &["handoff", "write", "build", "--session", ID],
    )
    .write_stdin(r#"{"summary": 3, "files_changed": [], "test_results": {"passed": 1, "failed": 0, "skipped": 0}}"#)
    .output()
    .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err = stderr_json(&output);
    assert_eq!(err["error"], "invalid");
    assert_eq!(
        err["hint"],
        format!(
            "summary: invalid type: integer `3`, expected a string; fix it and rerun `hwo handoff write build --session {ID}`"
        )
    );
    assert!(!dir.join("03-build.json").exists());

    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["stage"], "handoff");
    assert_eq!(rows[0]["handoff"], "build");
    assert_eq!(rows[0]["ok"], false);
    assert_eq!(fields(&rows[0]), vec!["summary".to_string()]);
}

#[test]
fn write_non_json_body_logs_a_failed_row_without_fields() {
    // Arrange
    let (repo, logs, dir) = repo();

    // Act
    let output = hwo(
        &repo,
        &logs,
        &["handoff", "write", "build", "--session", ID],
    )
    .write_stdin("{\"summary\": ")
    .output()
    .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(!dir.join("03-build.json").exists());
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["handoff"], "build");
    assert_eq!(rows[0]["ok"], false);
    assert!(fields(&rows[0]).is_empty());
}

#[test]
fn check_invalid_file_hint_names_the_file_and_the_first_field() {
    // Arrange
    let (repo, logs, dir) = repo();
    let path = dir.join("01b-research-guard.json");
    fs::write(
        &path,
        r#"{"recommendation":"a","risk_analysis":{},"warnings":[],"issue_risk":{}}"#,
    )
    .unwrap();

    // Act
    let output = hwo(
        &repo,
        &logs,
        &["handoff", "check", "guard", "--session", ID],
    )
    .output()
    .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let hint = stderr_json(&output)["hint"].as_str().unwrap().to_string();
    assert!(hint.contains("01b-research-guard.json: "), "{hint}");
    // `issue_risk` sorts before `risk_analysis`; deserializing stops at its
    // missing field, so `risk_analysis`'s own error never surfaces.
    assert!(
        hint.contains("issue_risk.outcome_alternative: missing"),
        "{hint}"
    );
    assert!(hint.ends_with(&format!("--session {ID}`")), "{hint}");

    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["handoff"], "guard");
    assert_eq!(rows[0]["ok"], false);
    assert_eq!(
        fields(&rows[0]),
        vec!["issue_risk.outcome_alternative".to_string()]
    );
}

#[test]
fn check_names_a_missing_consumer_read_field() {
    // Arrange: one case per field a later step reads; retry_instructions only on a fail.
    let scout = r#"{"recommendation":"a","conventions":[],"file_structure_summary":"s","premise":{"need":{"verdict":"sound","outcome":"o","evidence":["a"],"consumer":"c"},"now":{"verdict":"ready","preconditions":[]}},"existing_coverage":[]}"#;
    let guard = r#"{"recommendation":"a","risk_analysis":[],"warnings":[],"issue_risk":{"outcome_alternative":"none"},"implementation_constraints":[],"guard_test_gaps":[]}"#;
    let fail = r#"{"verdict":"fail","notes":"n","issues":[]}"#;
    let cases = [
        (
            "scout",
            "01a-research-scout.json",
            scout.replace("existing_coverage", "x_coverage"),
            "existing_coverage",
        ),
        (
            "guard",
            "01b-research-guard.json",
            guard.replace("implementation_constraints", "x_constraints"),
            "implementation_constraints",
        ),
        (
            "guard",
            "01b-research-guard.json",
            guard.replace("guard_test_gaps", "x_gaps"),
            "guard_test_gaps",
        ),
        (
            "check",
            "04-validation.json",
            fail.to_string(),
            "retry_instructions",
        ),
    ];
    for (stage, file, body, field) in cases {
        let (repo, logs, dir) = repo();
        fs::write(dir.join(file), body).unwrap();

        // Act
        let output = hwo(&repo, &logs, &["handoff", "check", stage, "--session", ID])
            .output()
            .unwrap();

        // Assert
        assert_eq!(output.status.code(), Some(2), "{stage}: {field}");
        let hint = stderr_json(&output)["hint"].as_str().unwrap().to_string();
        assert!(
            hint.contains(&format!("{field}: missing")),
            "{stage}: {hint}"
        );
        let rows = log_rows(&logs);
        assert_eq!(rows.len(), 1, "{stage}: {field}");
        assert_eq!(fields(&rows[0]), vec![field.to_string()], "{stage}");
    }
}

#[test]
fn check_pass_passes_without_retry_instructions() {
    // Arrange
    let (repo, logs, dir) = repo();
    fs::write(
        dir.join("04-validation.json"),
        r#"{"verdict":"pass","notes":"n","issues":[]}"#,
    )
    .unwrap();

    // Act
    let output = hwo(
        &repo,
        &logs,
        &["handoff", "check", "check", "--session", ID],
    )
    .output()
    .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0));
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["ok"], true);
}

#[test]
fn check_missing_file_hints_to_respawn_author() {
    // Arrange
    let (repo, logs, _dir) = repo();

    // Act
    let output = hwo(
        &repo,
        &logs,
        &["handoff", "check", "scout", "--session", ID],
    )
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

    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["handoff"], "scout");
    assert_eq!(rows[0]["ok"], false);
    assert_eq!(fields(&rows[0]), Vec::<String>::new());
}

#[test]
fn check_rejects_null_verdict_payloads_naming_the_field() {
    // Arrange
    let scout = r#"{"recommendation":"a","conventions":[],"file_structure_summary":"s","premise":{"need":{"verdict":"sound","outcome":"o","evidence":["a"],"consumer":"c"},"now":{"verdict":"ready","preconditions":[]}},"existing_coverage":[]}"#;
    let cases = [
        (
            scout.replace("\"verdict\":\"sound\"", "\"verdict\":{\"falsified\":null}"),
            "premise.need.verdict",
        ),
        (
            scout.replace("\"verdict\":\"ready\"", "\"verdict\":{\"blocked\":null}"),
            "premise.now.verdict",
        ),
    ];
    for (body, field) in cases {
        let (repo, logs, dir) = repo();
        fs::write(dir.join("01a-research-scout.json"), body).unwrap();

        // Act
        let output = hwo(
            &repo,
            &logs,
            &["handoff", "check", "scout", "--session", ID],
        )
        .output()
        .unwrap();

        // Assert
        assert_eq!(output.status.code(), Some(2), "{field}");
        let hint = stderr_json(&output)["hint"].as_str().unwrap().to_string();
        assert!(hint.contains(&format!("{field}: ")), "{field}: {hint}");
        let rows = log_rows(&logs);
        assert_eq!(rows.len(), 1, "{field}");
        assert_eq!(rows[0]["ok"], false, "{field}");
    }
}

#[test]
fn check_unknown_session_exits_two() {
    // Arrange
    let (repo, logs, _dir) = repo();

    // Act
    let output = hwo(
        &repo,
        &logs,
        &["handoff", "check", "plan", "--session", "42"],
    )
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
    let (repo, logs, _dir) = repo();

    // Act
    let output = hwo(&repo, &logs, &["handoff", "schema", "progress"])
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
    let (repo, logs, dir) = repo();
    fs::write(
        dir.join("03-build.json"),
        r#"{"summary":"s","files_changed":[],"test_results":{"passed":0,"failed":0,"skipped":0}}"#,
    )
    .unwrap();
    let cwd = repo.path().join(".worktrees").join(ID);
    fs::create_dir_all(&cwd).unwrap();

    // Act
    let output = Command::cargo_bin("hwo")
        .unwrap()
        .current_dir(&cwd)
        .args(["handoff", "check", "build"])
        .env("HWO_LOG_DIR", logs.path())
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(0), "{output:?}");
}

#[test]
fn non_numeric_session_id_exits_two() {
    // Arrange
    let (repo, logs, _dir) = repo();

    // Act
    let output = hwo(
        &repo,
        &logs,
        &["handoff", "check", "plan", "--session", "../x"],
    )
    .output()
    .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}

#[test]
fn check_with_an_unusable_log_dir_leaves_output_unchanged() {
    // Arrange: HWO_LOG_DIR whose parent component is a plain file, so no
    // directory can ever be created under it.
    let (repo, logs, dir) = repo();
    let path = dir.join("01b-research-guard.json");
    fs::write(
        &path,
        r#"{"recommendation":"a","risk_analysis":{},"warnings":[],"issue_risk":{}}"#,
    )
    .unwrap();
    let blocked = logs.path().join("blocked-file");
    fs::write(&blocked, "x").unwrap();
    let unusable = blocked.join("hwo");

    // Act
    let output = Command::cargo_bin("hwo")
        .unwrap()
        .current_dir(repo.path())
        .args(["handoff", "check", "guard", "--session", ID])
        .env("HWO_LOG_DIR", &unusable)
        .output()
        .unwrap();

    // Assert: byte-identical to the same call with a working log dir.
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let hint = stderr_json(&output)["hint"].as_str().unwrap().to_string();
    assert!(
        hint.contains("issue_risk.outcome_alternative: missing"),
        "{hint}"
    );
}

/// Each failed-check mode and the `reason` its journal row must carry.
/// Each failed-check mode: name, file setup, expected `reason` and exit code.
type FailedCheckMode<'a> = (&'a str, &'a dyn Fn(&PathBuf), &'a str, i32);

const FAILED_CHECK_MODES: &[FailedCheckMode] = &[
    ("missing", &|_: &PathBuf| {}, "missing", 2),
    (
        "not_json",
        &|dir: &PathBuf| fs::write(dir.join("01b-research-guard.json"), "{").unwrap(),
        "not_json",
        2,
    ),
    (
        "unreadable",
        &|dir: &PathBuf| {
            let path = dir.join("01b-research-guard.json");
            fs::write(&path, "{}").unwrap();
            let mut perms = fs::metadata(&path).unwrap().permissions();
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(0o000);
            fs::set_permissions(&path, perms).unwrap();
        },
        "unreadable",
        3,
    ),
];

#[test]
fn check_failure_rows_carry_the_reason_for_their_mode() {
    for (name, setup, reason, code) in FAILED_CHECK_MODES {
        // Arrange
        let (repo, logs, dir) = repo();
        setup(&dir);

        // Act
        let output = hwo(
            &repo,
            &logs,
            &["handoff", "check", "guard", "--session", ID],
        )
        .output()
        .unwrap();

        // Assert
        assert_eq!(output.status.code(), Some(*code), "{name}");
        let rows = log_rows(&logs);
        assert_eq!(rows.len(), 1, "{name}");
        assert_eq!(rows[0]["stage"], "handoff", "{name}");
        assert_eq!(rows[0]["session"], ID, "{name}");
        assert_eq!(rows[0]["handoff"], "guard", "{name}");
        assert_eq!(rows[0]["ok"], false, "{name}");
        assert_eq!(fields(&rows[0]), Vec::<String>::new(), "{name}");
        assert_eq!(rows[0]["reason"], *reason, "{name}");
    }
}

#[test]
fn pass_and_write_rows_carry_no_reason_key() {
    // Arrange
    let (repo, logs, dir) = repo();

    // Act: one failed write (non-JSON stdin), one ok write, one ok check.
    let failed_write = hwo(
        &repo,
        &logs,
        &["handoff", "write", "build", "--session", ID],
    )
    .write_stdin("{")
    .output()
    .unwrap();
    assert_eq!(failed_write.status.code(), Some(2));
    let ok_write = hwo(
        &repo,
        &logs,
        &["handoff", "write", "build", "--session", ID],
    )
    .write_stdin(
        r#"{"summary":"s","files_changed":[],"test_results":{"passed":0,"failed":0,"skipped":0}}"#,
    )
    .output()
    .unwrap();
    assert_eq!(ok_write.status.code(), Some(0));
    let ok_check = hwo(
        &repo,
        &logs,
        &["handoff", "check", "build", "--session", ID],
    )
    .output()
    .unwrap();
    assert_eq!(ok_check.status.code(), Some(0));

    // Assert: no row carries a `reason` key, whatever its `ok` or verb.
    let rows = log_rows(&logs);
    assert_eq!(rows.len(), 3);
    for row in &rows {
        assert!(row.get("reason").is_none(), "{row}");
    }
    assert_eq!(rows[0]["ok"], false);
    assert_eq!(rows[1]["ok"], true);
    assert_eq!(rows[2]["ok"], true);
    assert!(dir.join("03-build.json").exists());
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

use assert_cmd::Command;

fn hwo() -> Command {
    Command::cargo_bin("hwo").unwrap()
}

#[test]
fn help_lists_each_noun_with_an_example() {
    // Arrange / Act
    let output = hwo().arg("--help").output().unwrap();

    // Assert
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    for noun in ["session", "handoff", "gate", "judge"] {
        assert!(
            help.contains(&format!("(e.g. `hwo {noun} ")),
            "missing example for {noun}"
        );
    }
}

#[test]
fn unknown_subcommand_exits_two_with_suggestion() {
    // Arrange / Act
    let output = hwo().arg("sesion").output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("similar subcommand exists: 'session'"),
        "{stderr}"
    );
}

#[test]
fn stub_prints_one_json_line_on_stderr_and_exits_two() {
    // Arrange / Act
    let output = hwo()
        .args(["gate", "tier", "--files", "2"])
        .output()
        .unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(stderr.lines().count(), 1);
    let body: serde_json::Value = serde_json::from_str(&stderr).unwrap();
    assert!(body["error"].is_string());
    assert!(body["hint"].is_string());
}

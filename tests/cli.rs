// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command as Shell;

use assert_cmd::Command;
use serde_json::Value;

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

/// Parse stderr as exactly one compact JSON line.
fn json_line(stderr: &[u8]) -> Value {
    let text = String::from_utf8(stderr.to_vec()).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    serde_json::from_str(&text).unwrap()
}

#[test]
fn usage_error_is_one_json_line_exiting_two() {
    // Arrange / Act
    let output = hwo().args(["session", "new", "--bogus"]).output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let err = json_line(&output.stderr);
    assert_eq!(err["error"], "unexpected argument '--bogus' found");
    assert!(
        err["hint"]
            .as_str()
            .unwrap()
            .contains("Usage: hwo session new")
    );
}

#[test]
fn unknown_subcommand_suggestion_lands_in_hint() {
    // Arrange / Act
    let output = hwo().arg("sesion").output().unwrap();

    // Assert
    assert_eq!(output.status.code(), Some(2));
    let err = json_line(&output.stderr);
    let hint = err["hint"].as_str().unwrap();
    assert!(
        hint.contains("similar subcommand exists: 'session'"),
        "{hint}"
    );
}

#[test]
fn version_stays_plain_text_exiting_zero() {
    // Arrange / Act
    let output = hwo().arg("--version").output().unwrap();

    // Assert
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.starts_with("hwo "), "{stdout}");
}

/// The `--help` of `path` and the subcommands it lists, depth first.
fn helps(path: Vec<String>, out: &mut Vec<(Vec<String>, String)>) {
    let output = hwo().args(&path).arg("--help").output().unwrap();
    let help = String::from_utf8(output.stdout).unwrap();
    let subcommands: Vec<String> = help
        .lines()
        .skip_while(|l| *l != "Commands:")
        .skip(1)
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_whitespace().next())
        .filter(|name| *name != "help")
        .map(String::from)
        .collect();
    out.push((path.clone(), help));
    for name in subcommands {
        helps([path.clone(), vec![name]].concat(), out);
    }
}

#[test]
fn every_help_example_runs_past_parsing() {
    // Arrange: a temp git repo without origin, a failing gh stub, no credentials
    let tmp = tempfile::TempDir::new().unwrap();
    let (repo, bin, logs) = (
        tmp.path().join("repo"),
        tmp.path().join("bin"),
        tmp.path().join("logs"),
    );
    for dir in [&repo, &bin, &logs] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(bin.join("gh"), "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(bin.join("gh"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink(env!("CARGO_BIN_EXE_hwo"), bin.join("hwo")).unwrap();
    fs::write(repo.join("plan.json"), "{}").unwrap();
    fs::write(repo.join("claims.json"), r#"{"claims":[]}"#).unwrap();
    let git = Shell::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status();
    assert!(git.unwrap().success());
    let mut all = Vec::new();
    helps(Vec::new(), &mut all);

    for (path, help) in all {
        let example = help.trim_end().lines().last().unwrap();
        let example = example
            .strip_prefix("Example: ")
            .unwrap_or_else(|| panic!("`hwo {}` --help must end with an example", path.join(" ")));

        // Act
        let output = run_example(example, &repo, &bin, &logs);

        // Assert: hwo ran (stderr is empty or one JSON error) and clap accepted the arguments
        let ctx = format!("{example}: {}", String::from_utf8_lossy(&output.stderr));
        if !output.stderr.is_empty() {
            let err = json_line(&output.stderr);
            let usage = err["hint"].as_str().unwrap().contains("try '--help'");
            assert!(!usage, "{ctx}");
        }
        assert!(output.status.code().is_some(), "{ctx}");
    }
}

fn run_example(example: &str, repo: &Path, bin: &Path, logs: &Path) -> std::process::Output {
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let mut cmd = Shell::new("/bin/sh");
    cmd.args(["-c", example])
        .current_dir(repo)
        .env("PATH", path)
        .env("HWO_LOG_DIR", logs)
        .env_remove("HWO_MODEL");
    for (key, _) in std::env::vars().filter(|(k, _)| k.starts_with("CLOUDFLARE_")) {
        cmd.env_remove(key);
    }
    cmd.output().unwrap()
}

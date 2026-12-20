// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo session` against a temp repo with a local bare origin and a stub `gh`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::TempDir;

/// Stub gh: issue 9 fails, other issues echo a snapshot, `pr list` finds no merged PR.
const GH_STUB: &str = r#"#!/bin/sh
case "$1 $2 $3" in
  "issue view 9") echo "HTTP 404: Not Found" >&2; exit 1 ;;
  "issue view "*) printf '{"number":%s,"title":"t","body":"b","url":"u"}\n' "$3" ;;
  "pr list "*) echo "[]" ;;
  *) exit 1 ;;
esac
"#;

struct Fixture {
    _tmp: TempDir,
    repo: PathBuf,
    bin: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (repo, origin, bin) = (root.join("repo"), root.join("origin.git"), root.join("bin"));
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&bin).unwrap();
        let gh = bin.join("gh");
        fs::write(&gh, GH_STUB).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        let fixture = Fixture {
            _tmp: tmp,
            repo,
            bin,
        };
        fixture.git(&root, &["init", "-q", "--bare", origin.to_str().unwrap()]);
        fixture.git(&fixture.repo, &["init", "-q", "-b", "main"]);
        fixture.git(
            &fixture.repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        fs::write(fixture.repo.join(".gitignore"), ".worktrees/\n").unwrap();
        fixture.commit(&fixture.repo, "init");
        fixture.git(&fixture.repo, &["push", "-q", "origin", "main"]);
        fixture
    }

    fn cmd(&self, program: &str, dir: &Path) -> Command {
        let path = format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap());
        let mut cmd = Command::new(program);
        cmd.current_dir(dir)
            .env("PATH", path)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com");
        cmd
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.cmd("git", dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn commit(&self, dir: &Path, name: &str) -> String {
        fs::write(dir.join(name), name).unwrap();
        self.git(dir, &["add", "-A"]);
        self.git(dir, &["commit", "-q", "-m", name]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    fn hwo_in(&self, dir: &Path, args: &[&str]) -> Output {
        self.cmd(env!("CARGO_BIN_EXE_hwo"), dir)
            .arg("session")
            .args(args)
            .output()
            .unwrap()
    }

    fn hwo(&self, args: &[&str]) -> Output {
        self.hwo_in(&self.repo, args)
    }

    fn new_session(&self) -> Value {
        stdout_json(&self.hwo(&["new"]))
    }

    fn hwo_dir(&self) -> PathBuf {
        self.repo.join(".git/hwo")
    }
}

fn stdout_json(out: &Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn stderr_json(out: &Output) -> Value {
    assert!(out.stdout.is_empty(), "{out:?}");
    serde_json::from_slice(&out.stderr).unwrap()
}

#[test]
fn new_creates_worktree_branch_dir_and_issue_snapshot() {
    // Arrange
    let fx = Fixture::new();

    // Act
    let report = stdout_json(&fx.hwo(&["new", "--issue", "7"]));

    // Assert
    let id = report["session"].as_u64().unwrap();
    let worktree = fx.repo.join(format!(".worktrees/{id}"));
    let dir = fx.hwo_dir().join(id.to_string());
    assert_eq!(
        report,
        json!({
            "session": id,
            "worktree": worktree.display().to_string(),
            "branch": format!("feat/session-{id}"),
            "dir": dir.display().to_string(),
            "issues": [7],
        })
    );
    assert!(worktree.join(".git").exists());
    let snapshot: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("issue-7.json")).unwrap()).unwrap();
    assert_eq!(snapshot["number"], 7);
}

#[test]
fn new_skips_ids_already_taken_in_the_same_second() {
    // Arrange
    let fx = Fixture::new();
    let first = fx.new_session()["session"].as_u64().unwrap();
    for id in first + 1..first + 4 {
        fs::create_dir_all(fx.hwo_dir().join(id.to_string())).unwrap();
    }

    // Act
    let second = fx.new_session()["session"].as_u64().unwrap();

    // Assert
    assert!(second >= first + 4, "{first} {second}");
}

#[test]
fn failed_issue_snapshot_exits_three_without_a_worktree() {
    // Arrange
    let fx = Fixture::new();

    // Act
    let out = fx.hwo(&["new", "--issue", "7", "--issue", "9"]);

    // Assert
    assert_eq!(out.status.code(), Some(3));
    assert!(
        stderr_json(&out)["error"]
            .as_str()
            .unwrap()
            .contains("issue view 9")
    );
    assert!(!fx.repo.join(".worktrees").exists());
    assert!(!fx.hwo_dir().exists());
    assert_eq!(fx.git(&fx.repo, &["branch", "--list", "feat/*"]), "");
}

#[test]
fn resume_reattaches_surviving_branch_without_reset() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.new_session();
    let id = report["session"].to_string();
    let worktree = PathBuf::from(report["worktree"].as_str().unwrap());
    let head = fx.commit(&worktree, "work");
    fx.git(
        &fx.repo,
        &["worktree", "remove", worktree.to_str().unwrap()],
    );

    // Act
    let resumed = stdout_json(&fx.hwo(&["resume", &id]));

    // Assert
    assert_eq!(resumed["branch"], report["branch"]);
    assert_eq!(fx.git(&worktree, &["rev-parse", "HEAD"]), head);
}

#[test]
fn resume_infers_session_from_cwd() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.new_session();
    let worktree = PathBuf::from(report["worktree"].as_str().unwrap());

    // Act
    let resumed = stdout_json(&fx.hwo_in(&worktree, &["resume"]));

    // Assert
    assert_eq!(resumed["session"], report["session"]);
}

#[test]
fn list_reports_worktree_branch_phase_and_pr_url() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.new_session();
    let progress = json!({"phases": {"SETUP": "done", "RESEARCH": "in_progress"}, "pr_url": "https://example.com/pr/1"});
    let dir = PathBuf::from(report["dir"].as_str().unwrap());
    fs::write(dir.join("00-progress.json"), progress.to_string()).unwrap();

    // Act
    let listed = stdout_json(&fx.hwo(&["list"]));

    // Assert
    assert_eq!(
        listed,
        json!({"sessions": [{
            "session": report["session"],
            "worktree": true,
            "branch": report["branch"],
            "phase": "RESEARCH",
            "pr_url": "https://example.com/pr/1",
        }]})
    );
}

#[test]
fn list_without_progress_reports_nulls() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.new_session();
    fx.git(
        &fx.repo,
        &["worktree", "remove", report["worktree"].as_str().unwrap()],
    );

    // Act
    let listed = stdout_json(&fx.hwo(&["list"]));

    // Assert
    let entry = &listed["sessions"][0];
    assert_eq!(entry["worktree"], false);
    assert_eq!(entry["branch"], report["branch"]);
    assert_eq!(entry["phase"], Value::Null);
    assert_eq!(entry["pr_url"], Value::Null);
}

#[test]
fn clean_removes_merged_session_and_purge_deletes_dir() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.new_session();
    let id = report["session"].to_string();

    // Act
    let cleaned = stdout_json(&fx.hwo(&["clean", &id, "--purge"]));

    // Assert
    assert_eq!(cleaned["purged"], true);
    assert!(!Path::new(report["worktree"].as_str().unwrap()).exists());
    assert!(!Path::new(report["dir"].as_str().unwrap()).exists());
    assert_eq!(fx.git(&fx.repo, &["branch", "--list", "feat/*"]), "");
}

#[test]
fn clean_refuses_dirty_worktree_unless_forced() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.new_session();
    let id = report["session"].to_string();
    let worktree = PathBuf::from(report["worktree"].as_str().unwrap());
    fs::write(worktree.join("scratch"), "x").unwrap();

    // Act
    let refused = fx.hwo(&["clean", &id]);
    let forced = fx.hwo(&["clean", &id, "--force"]);

    // Assert
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        stderr_json(&refused)["hint"]
            .as_str()
            .unwrap()
            .contains("--force")
    );
    stdout_json(&forced);
    assert!(!worktree.exists());
    assert!(Path::new(report["dir"].as_str().unwrap()).exists());
}

#[test]
fn clean_refuses_unmerged_branch() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.new_session();
    let worktree = PathBuf::from(report["worktree"].as_str().unwrap());
    fx.commit(&worktree, "work");

    // Act
    let out = fx.hwo(&["clean", &report["session"].to_string()]);

    // Assert
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr_json(&out)["error"]
            .as_str()
            .unwrap()
            .contains("not merged")
    );
    assert!(worktree.exists());
}

#[test]
fn unknown_id_exits_two_with_hint_listing_sessions() {
    // Arrange
    let fx = Fixture::new();
    let id = fx.new_session()["session"].to_string();

    // Act
    let out = fx.hwo(&["resume", "1"]);

    // Assert
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr_json(&out)["hint"].as_str().unwrap().contains(&id));
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo session` against a temp repo with a local bare origin and a stub `gh`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use tempfile::TempDir;

/// Stub gh: issue 9 fails, other issues echo a snapshot, `pr list` prints `$GH_PRS`
/// (default: no merged PR) or fails when it is `fail`.
const GH_STUB: &str = r#"#!/bin/sh
case "$1 $2 $3" in
  "issue view 9") echo "HTTP 404: Not Found" >&2; exit 1 ;;
  "issue view "*) printf '{"number":%s,"title":"t","body":"b","url":"u"}\n' "$3" ;;
  "pr list "*) [ "$GH_PRS" = fail ] && exit 1; echo "${GH_PRS:-[]}" ;;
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
        self.hwo_cmd(dir, args).output().unwrap()
    }

    fn hwo_cmd(&self, dir: &Path, args: &[&str]) -> Command {
        let mut cmd = self.cmd(env!("CARGO_BIN_EXE_hwo"), dir);
        cmd.arg("session").args(args);
        cmd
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

/// The session id, a string in every output.
fn id(report: &Value) -> String {
    report["session"].as_str().unwrap().to_string()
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
    let id = id(&report);
    let worktree = fx.repo.join(format!(".worktrees/{id}"));
    let dir = fx.hwo_dir().join(&id);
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
    let exclude = fs::read_to_string(fx.repo.join(".git/info/exclude")).unwrap_or_default();
    assert!(
        !exclude.contains(".worktrees/"),
        "already ignored: {exclude}"
    );
}

#[test]
fn new_skips_ids_already_taken_in_the_same_second() {
    // Arrange
    let fx = Fixture::new();
    let first: u64 = id(&fx.new_session()).parse().unwrap();
    for id in first + 1..first + 4 {
        fs::create_dir_all(fx.hwo_dir().join(id.to_string())).unwrap();
    }

    // Act
    let second: u64 = id(&fx.new_session()).parse().unwrap();

    // Assert
    assert!(second >= first + 4, "{first} {second}");
}

#[test]
fn new_skips_ids_whose_branch_already_exists() {
    // Arrange
    let fx = Fixture::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let stale: Vec<u64> = (now..now + 8).collect();
    for id in &stale {
        fx.git(&fx.repo, &["branch", &format!("feat/session-{id}"), "HEAD"]);
    }

    // Act
    let out = fx.hwo(&["new"]);

    // Assert
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let id: u64 = id(&stdout_json(&out)).parse().unwrap();
    assert!(!stale.contains(&id), "reused stale branch id {id}");
}

#[test]
fn failed_worktree_add_removes_the_claimed_session_dir() {
    // Arrange: a post-checkout hook that fails makes `git worktree add` fail
    // after the session dir was already claimed.
    let fx = Fixture::new();
    let hook = fx.repo.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    // Act
    let out = fx.hwo(&["new"]);

    // Assert: the claimed dir, branch, and worktree are all cleaned up.
    assert!(!out.status.success(), "{out:?}");
    let hwo = fx.hwo_dir();
    let leftover = fs::read_dir(&hwo)
        .map(|entries| entries.filter_map(|e| e.ok()).count())
        .unwrap_or(0);
    assert_eq!(leftover, 0, "orphan files in {}", hwo.display());
    assert_eq!(fx.git(&fx.repo, &["branch", "--list", "feat/*"]), "");
    let worktrees = fx.git(&fx.repo, &["worktree", "list", "--porcelain"]);
    assert_eq!(worktrees.matches("worktree ").count(), 1, "{worktrees}");
    let wt = fx.repo.join(".worktrees");
    let entries = fs::read_dir(&wt)
        .map(|entries| entries.filter_map(|e| e.ok()).count())
        .unwrap_or(0);
    assert_eq!(entries, 0, "orphan files in {}", wt.display());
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
fn new_with_task_and_issue_stores_both() {
    // Arrange
    let fx = Fixture::new();

    // Act
    let report = stdout_json(&fx.hwo(&["new", "--issue", "7", "--task", "Fix the redirect\n"]));

    // Assert
    let dir = fx.hwo_dir().join(id(&report));
    assert_eq!(report["issues"], json!([7]));
    assert!(dir.join("issue-7.json").exists());
    assert_eq!(
        fs::read_to_string(dir.join("task.md")).unwrap(),
        "Fix the redirect\n"
    );
}

#[test]
fn blank_task_exits_two_before_git_runs() {
    // Arrange
    let fx = Fixture::new();

    // Act
    let out = fx.hwo(&["new", "--task", " \n"]);

    // Assert
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr_json(&out)["error"]
            .as_str()
            .unwrap()
            .contains("blank")
    );
    assert!(!fx.repo.join(".worktrees").exists());
}

#[test]
fn resume_reattaches_surviving_branch_without_reset() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.new_session();
    let id = id(&report);
    let worktree = PathBuf::from(report["worktree"].as_str().unwrap());
    let head = fx.commit(&worktree, "work");
    fx.git(
        &fx.repo,
        &["worktree", "remove", worktree.to_str().unwrap()],
    );

    // Act
    let resumed = stdout_json(&fx.hwo(&["resume", "--session", &id]));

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
    let progress =
        json!({"phases": {"SETUP": "done", "RESEARCH": "skipped", "PLAN": "in_progress"}});
    let check = json!({"verdict": "pass", "pr_url": "https://example.com/pr/1"});
    let dir = PathBuf::from(report["dir"].as_str().unwrap());
    fs::write(dir.join("00-progress.json"), progress.to_string()).unwrap();
    fs::write(dir.join("04-validation.json"), check.to_string()).unwrap();

    // Act
    let listed = stdout_json(&fx.hwo(&["list"]));

    // Assert
    assert_eq!(
        listed,
        json!({"sessions": [{
            "session": report["session"],
            "worktree": true,
            "branch": report["branch"],
            "phase": "PLAN",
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
    let id = id(&report);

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
    let id = id(&report);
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
    let out = fx.hwo(&["clean", &id(&report)]);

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
    let id = id(&fx.new_session());

    // Act
    let out = fx.hwo(&["resume", "1"]);

    // Assert
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr_json(&out)["hint"].as_str().unwrap().contains(&id));
}

#[test]
fn failed_worktree_add_exits_three_without_looping_or_leaving_a_branch() {
    // Arrange
    let fx = Fixture::new();
    fs::write(fx.repo.join(".worktrees"), "not a directory").unwrap();

    // Act
    let out = fx.hwo(&["new"]);

    // Assert
    assert_eq!(out.status.code(), Some(3));
    assert!(
        stderr_json(&out)["hint"]
            .as_str()
            .unwrap()
            .contains(".worktrees")
    );
    assert_eq!(fx.git(&fx.repo, &["branch", "--list", "feat/*"]), "");
}

#[test]
fn failed_post_checkout_hook_leaves_no_worktree_or_branch() {
    // Arrange
    let fx = Fixture::new();
    let hook = fx.repo.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    // Act
    let out = fx.hwo(&["new"]);

    // Assert
    assert_eq!(out.status.code(), Some(3));
    assert!(
        stderr_json(&out)["hint"]
            .as_str()
            .unwrap()
            .contains(".worktrees")
    );
    assert_eq!(fx.git(&fx.repo, &["branch", "--list", "feat/*"]), "");
    let worktrees = fx.git(&fx.repo, &["worktree", "list", "--porcelain"]);
    assert_eq!(worktrees.matches("worktree ").count(), 1, "{worktrees}");
}

#[test]
fn concurrent_new_calls_all_succeed_after_origin_moved() {
    // Arrange
    let fx = Fixture::new();
    for round in 0..3 {
        fx.commit(&fx.repo, &format!("upstream-{round}"));
        fx.git(&fx.repo, &["push", "-q", "origin", "main"]);
        fx.git(
            &fx.repo,
            &["update-ref", "refs/remotes/origin/main", "HEAD~1"],
        );

        // Act
        let children: Vec<_> = (0..6)
            .map(|_| {
                fx.hwo_cmd(&fx.repo, &["new"])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let outs: Vec<_> = children
            .into_iter()
            .map(|c| c.wait_with_output().unwrap())
            .collect();

        // Assert
        assert!(outs.iter().all(|o| o.status.success()), "{outs:?}");
    }
    let listed = stdout_json(&fx.hwo(&["list"]));
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 18);
}

#[test]
fn base_starting_with_a_dash_exits_two_before_git_runs() {
    // Arrange
    let fx = Fixture::new();
    let marker = fx.repo.join("pwned");
    let injected = format!(
        "--base=--upload-pack=touch {};git-upload-pack",
        marker.display()
    );

    // Act
    let new = fx.hwo(&["new", &injected]);
    let clean = fx.hwo(&["clean", "1", "--base=-x"]);

    // Assert
    assert_eq!(new.status.code(), Some(2));
    assert_eq!(clean.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&new.stderr).contains("--base main"));
    assert!(!marker.exists());
}

#[test]
fn outside_a_checkout_names_the_cause_and_suggests_session() {
    // Arrange
    let fx = Fixture::new();

    // Act
    let outside = fx.hwo_in(fx.repo.parent().unwrap(), &["list"]);

    // Assert: exit 3, and the hint names the cwd rather than the git version
    assert_eq!(outside.status.code(), Some(3));
    let hint = stderr_json(&outside)["hint"].as_str().unwrap().to_string();
    assert!(
        hint.contains("not inside a git worktree") && hint.contains("--session"),
        "{hint}"
    );
}

#[test]
fn clean_refuses_detached_head_with_unreachable_commits() {
    // Arrange
    let fx = Fixture::new();
    let (lost, kept) = (fx.new_session(), fx.new_session());
    for report in [&lost, &kept] {
        let worktree = PathBuf::from(report["worktree"].as_str().unwrap());
        fx.git(&worktree, &["checkout", "-q", "--detach"]);
    }
    let lost_worktree = PathBuf::from(lost["worktree"].as_str().unwrap());
    fx.commit(&lost_worktree, "detached-work");

    // Act
    let refused = fx.hwo(&["clean", "--session", &id(&lost)]);
    let cleaned = fx.hwo(&["clean", "--session", &id(&kept)]);

    // Assert
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        stderr_json(&refused)["hint"]
            .as_str()
            .unwrap()
            .contains("switch -c")
    );
    assert!(lost_worktree.exists());
    assert_eq!(stdout_json(&cleaned)["worktree_removed"], true);
}

#[test]
fn clean_never_deletes_the_base_branch() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.new_session();
    fx.git(&fx.repo, &["checkout", "-q", "-b", "other"]);
    let worktree = PathBuf::from(report["worktree"].as_str().unwrap());
    fx.git(&worktree, &["switch", "-q", "main"]);

    // Act
    let cleaned = stdout_json(&fx.hwo(&["clean", &id(&report)]));

    // Assert
    assert_eq!(cleaned["branch_removed"], Value::Null);
    assert_eq!(fx.git(&fx.repo, &["branch", "--list", "main"]), "main");
}

#[test]
fn broken_worktree_is_listed_and_only_forced_clean_removes_it() {
    // Arrange
    let fx = Fixture::new();
    let (broken, healthy) = (fx.new_session(), fx.new_session());
    fs::remove_dir_all(fx.repo.join(".git/worktrees").join(id(&broken))).unwrap();

    // Act
    let listed = stdout_json(&fx.hwo(&["list"]));
    let refused = fx.hwo(&["clean", &id(&broken)]);
    let forced = stdout_json(&fx.hwo(&["clean", &id(&broken), "--force"]));

    // Assert
    let sessions = listed["sessions"].as_array().unwrap();
    assert_eq!(sessions[0]["worktree"], false);
    assert_eq!(sessions[1]["branch"], healthy["branch"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        stderr_json(&refused)["hint"]
            .as_str()
            .unwrap()
            .contains("--force")
    );
    assert_eq!(forced["worktree_removed"], true);
    assert!(!Path::new(broken["worktree"].as_str().unwrap()).exists());
}

#[test]
fn squash_merge_counts_only_when_the_pr_head_is_the_local_tip() {
    // Arrange
    let fx = Fixture::new();
    let (stale, merged) = (fx.new_session(), fx.new_session());
    let stale_wt = PathBuf::from(stale["worktree"].as_str().unwrap());
    let old_tip = fx.commit(&stale_wt, "squashed");
    fx.commit(&stale_wt, "after-merge");
    let tip = fx.commit(Path::new(merged["worktree"].as_str().unwrap()), "squashed");
    let prs = |oid: &str| format!(r#"[{{"headRefOid":"{oid}"}}]"#);

    // Act
    let refused = fx
        .hwo_cmd(&fx.repo, &["clean", &id(&stale)])
        .env("GH_PRS", prs(&old_tip))
        .output()
        .unwrap();
    let cleaned = fx
        .hwo_cmd(&fx.repo, &["clean", &id(&merged)])
        .env("GH_PRS", prs(&tip))
        .output()
        .unwrap();

    // Assert
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(stdout_json(&cleaned)["branch_removed"], merged["branch"]);
}

#[test]
fn gh_failure_in_clean_hints_force() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.new_session();
    fx.commit(Path::new(report["worktree"].as_str().unwrap()), "work");

    // Act
    let out = fx
        .hwo_cmd(&fx.repo, &["clean", &id(&report)])
        .env("GH_PRS", "fail")
        .output()
        .unwrap();

    // Assert
    assert_eq!(out.status.code(), Some(3));
    let hint = stderr_json(&out)["hint"].as_str().unwrap().to_string();
    assert!(
        hint.contains("gh auth status") && hint.contains("--force"),
        "{hint}"
    );
}

#[test]
fn new_excludes_worktrees_once_when_not_ignored() {
    // Arrange
    let fx = Fixture::new();
    fs::remove_file(fx.repo.join(".gitignore")).unwrap();

    // Act
    fx.new_session();
    fx.new_session();

    // Assert
    let exclude = fs::read_to_string(fx.repo.join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.matches(".worktrees/").count(), 1, "{exclude}");
    assert_eq!(fx.git(&fx.repo, &["status", "--porcelain"]), "D .gitignore");
}

#[test]
fn new_in_a_submodule_roots_worktrees_in_the_submodule() {
    // Arrange
    let fx = Fixture::new();
    let sup = fx.repo.parent().unwrap().join("super");
    fs::create_dir_all(&sup).unwrap();
    fx.git(&sup, &["init", "-q", "-b", "main"]);
    let origin = fx.repo.parent().unwrap().join("origin.git");
    let origin = origin.to_str().unwrap();
    fx.git(
        &sup,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            "-b",
            "main",
            origin,
            "sub",
        ],
    );
    let sub = sup.join("sub");

    // Act
    let report = stdout_json(&fx.hwo_in(&sub, &["new"]));

    // Assert
    let worktree = sub.join(".worktrees").join(id(&report));
    assert_eq!(report["worktree"], worktree.display().to_string());
    assert!(worktree.join(".git").exists());
    assert!(
        report["dir"]
            .as_str()
            .unwrap()
            .starts_with(&sup.join(".git/modules/sub").display().to_string())
    );
}

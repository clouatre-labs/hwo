// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo session` against a temp repo with a local bare origin and a stub `gh`.

use std::fs::{self, FileTimes};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::SystemTime;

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

/// Fake git wrapping the real one (resolved before PATH modification). Every
/// command execs the real git except the scripted `worktree add`: when no
/// worktree lock exists it emulates a sibling prune landing in the add window —
/// it creates a dangling-gitdir admin dir, runs the real prune (which deletes
/// it), then dies with git's `locked` fatal from the stolen window.
const RACE_GIT_SHIM: &str = r##"#!/bin/sh
REAL="__REAL_GIT__"
COMMON="$($REAL rev-parse --git-common-dir 2>/dev/null)"
LOCK="$COMMON/hwo-lock"
if [ "$1 $2" = "worktree add" ] && [ ! -d "$LOCK" ]; then
  admin="$COMMON/worktrees/$(basename "$3")"
  mkdir -p "$admin"
  printf 'gitdir: %s\n' "$3" > "$admin/gitdir"
  $REAL worktree prune
  echo "fatal: could not open '$admin/locked' for writing: No such file or directory" >&2
  exit 1
fi
exec "$REAL" "$@"
"##;

struct Fixture {
    _tmp: TempDir,
    repo: PathBuf,
    bin: PathBuf,
    /// Dir with a fake `git` shim, prepended to PATH once installed.
    shim: Option<PathBuf>,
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
            shim: None,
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
        let prefix = self
            .shim
            .as_ref()
            .map_or(String::new(), |d| format!("{}:", d.display()));
        let path = format!(
            "{prefix}{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap()
        );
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

    fn create_session(&self) -> Value {
        stdout_json(&self.hwo(&["create"]))
    }

    fn hwo_dir(&self) -> PathBuf {
        self.repo.join(".git/hwo")
    }

    /// Installs the fake git shim that emulates a sibling prune stealing an
    /// in-flight `worktree add`; the real git path is resolved before the shim
    /// dir is prepended to PATH.
    fn with_prune_race_shim(&mut self) -> &mut Self {
        let real = String::from_utf8(
            Command::new("sh")
                .arg("-c")
                .arg("command -v git")
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();
        let dir = self._tmp.path().join("shim");
        fs::create_dir_all(&dir).unwrap();
        let git = dir.join("git");
        fs::write(&git, RACE_GIT_SHIM.replace("__REAL_GIT__", &real)).unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
        self.shim = Some(dir);
        self
    }

    /// The lock dir serializing prune against add.
    fn lock_dir(&self) -> PathBuf {
        self.repo.join(".git/hwo-lock")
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
fn create_adds_worktree_branch_dir_and_issue_snapshot() {
    // Arrange
    let fx = Fixture::new();

    // Act
    let report = stdout_json(&fx.hwo(&["create", "--issue", "7"]));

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
fn create_skips_ids_already_taken_in_the_same_second() {
    // Arrange
    let fx = Fixture::new();
    let first: u64 = id(&fx.create_session()).parse().unwrap();
    for id in first + 1..first + 4 {
        fs::create_dir_all(fx.hwo_dir().join(id.to_string())).unwrap();
    }

    // Act
    let second: u64 = id(&fx.create_session()).parse().unwrap();

    // Assert
    assert!(second >= first + 4, "{first} {second}");
}

#[test]
fn create_skips_ids_whose_branch_already_exists() {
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
    let out = fx.hwo(&["create"]);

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
    let out = fx.hwo(&["create"]);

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
    let out = fx.hwo(&["create", "--issue", "7", "--issue", "9"]);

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
fn create_with_task_and_issue_stores_both() {
    // Arrange
    let fx = Fixture::new();

    // Act
    let report = stdout_json(&fx.hwo(&["create", "--issue", "7", "--task", "Fix the redirect\n"]));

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
    let out = fx.hwo(&["create", "--task", " \n"]);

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
    let report = fx.create_session();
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
    let report = fx.create_session();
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
    let report = fx.create_session();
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
    let report = fx.create_session();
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
fn delete_removes_merged_session_and_purge_deletes_dir() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.create_session();
    let id = id(&report);

    // Act
    let deleted = stdout_json(&fx.hwo(&["delete", &id, "--purge"]));

    // Assert
    assert_eq!(deleted["purged"], true);
    assert!(!Path::new(report["worktree"].as_str().unwrap()).exists());
    assert!(!Path::new(report["dir"].as_str().unwrap()).exists());
    assert_eq!(fx.git(&fx.repo, &["branch", "--list", "feat/*"]), "");
}

#[test]
fn delete_refuses_dirty_worktree_unless_forced() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.create_session();
    let id = id(&report);
    let worktree = PathBuf::from(report["worktree"].as_str().unwrap());
    fs::write(worktree.join("scratch"), "x").unwrap();

    // Act
    let refused = fx.hwo(&["delete", &id]);
    let forced = fx.hwo(&["delete", &id, "--force"]);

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
fn delete_refuses_unmerged_branch() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.create_session();
    let worktree = PathBuf::from(report["worktree"].as_str().unwrap());
    fx.commit(&worktree, "work");

    // Act
    let out = fx.hwo(&["delete", &id(&report)]);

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
fn delete_removes_the_placeholder_branch_after_a_rename() {
    // Arrange: the worktree moved from `feat/session-<id>` to the plan's branch.
    let fx = Fixture::new();
    let report = fx.create_session();
    let worktree = PathBuf::from(report["worktree"].as_str().unwrap());
    fx.git(&worktree, &["checkout", "-q", "-B", "12-plan"]);

    // Act
    let deleted = stdout_json(&fx.hwo(&["delete", &id(&report)]));

    // Assert
    assert_eq!(deleted["branch_removed"], "12-plan");
    assert_eq!(fx.git(&fx.repo, &["branch", "--list", "feat/*"]), "");
}

#[test]
fn delete_keeps_a_placeholder_branch_with_unmerged_commits() {
    // Arrange: the placeholder holds a commit `origin/main` lacks; the plan's branch is merged.
    for force in [false, true] {
        let fx = Fixture::new();
        let report = fx.create_session();
        let id = id(&report);
        let worktree = PathBuf::from(report["worktree"].as_str().unwrap());
        fx.commit(&worktree, "work");
        fx.git(
            &worktree,
            &["checkout", "-q", "-B", "12-plan", "origin/main"],
        );

        // Act
        let mut args = vec!["delete", id.as_str()];
        args.extend(force.then_some("--force"));
        let deleted = stdout_json(&fx.hwo(&args));

        // Assert
        assert_eq!(deleted["branch_removed"], "12-plan");
        let kept = fx.git(&fx.repo, &["branch", "--list", "feat/*"]);
        assert!(kept.contains(&format!("feat/session-{id}")), "{kept}");
    }
}

#[test]
fn unknown_id_exits_two_with_hint_listing_sessions() {
    // Arrange
    let fx = Fixture::new();
    let id = id(&fx.create_session());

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
    let out = fx.hwo(&["create"]);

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
    let out = fx.hwo(&["create"]);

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
fn concurrent_create_calls_all_succeed_after_origin_moved() {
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
                fx.hwo_cmd(&fx.repo, &["create"])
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
    let create = fx.hwo(&["create", &injected]);
    let delete = fx.hwo(&["delete", "1", "--base=-x"]);

    // Assert
    assert_eq!(create.status.code(), Some(2));
    assert_eq!(delete.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&create.stderr).contains("--base main"));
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
fn delete_refuses_detached_head_with_unreachable_commits() {
    // Arrange
    let fx = Fixture::new();
    let (lost, kept) = (fx.create_session(), fx.create_session());
    for report in [&lost, &kept] {
        let worktree = PathBuf::from(report["worktree"].as_str().unwrap());
        fx.git(&worktree, &["checkout", "-q", "--detach"]);
    }
    let lost_worktree = PathBuf::from(lost["worktree"].as_str().unwrap());
    fx.commit(&lost_worktree, "detached-work");

    // Act
    let refused = fx.hwo(&["delete", "--session", &id(&lost)]);
    let deleted = fx.hwo(&["delete", "--session", &id(&kept)]);

    // Assert
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        stderr_json(&refused)["hint"]
            .as_str()
            .unwrap()
            .contains("switch -c")
    );
    assert!(lost_worktree.exists());
    assert_eq!(stdout_json(&deleted)["worktree_removed"], true);
}

#[test]
fn delete_never_deletes_the_base_branch() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.create_session();
    fx.git(&fx.repo, &["checkout", "-q", "-b", "other"]);
    let worktree = PathBuf::from(report["worktree"].as_str().unwrap());
    fx.git(&worktree, &["switch", "-q", "main"]);

    // Act
    let deleted = stdout_json(&fx.hwo(&["delete", &id(&report)]));

    // Assert
    assert_eq!(deleted["branch_removed"], Value::Null);
    assert_eq!(fx.git(&fx.repo, &["branch", "--list", "main"]), "main");
}

#[test]
fn broken_worktree_is_listed_and_only_forced_delete_removes_it() {
    // Arrange
    let fx = Fixture::new();
    let (broken, healthy) = (fx.create_session(), fx.create_session());
    fs::remove_dir_all(fx.repo.join(".git/worktrees").join(id(&broken))).unwrap();

    // Act
    let listed = stdout_json(&fx.hwo(&["list"]));
    let refused = fx.hwo(&["delete", &id(&broken)]);
    let forced = stdout_json(&fx.hwo(&["delete", &id(&broken), "--force"]));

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
    let (stale, merged) = (fx.create_session(), fx.create_session());
    let stale_wt = PathBuf::from(stale["worktree"].as_str().unwrap());
    let old_tip = fx.commit(&stale_wt, "squashed");
    fx.commit(&stale_wt, "after-merge");
    let tip = fx.commit(Path::new(merged["worktree"].as_str().unwrap()), "squashed");
    let prs = |oid: &str| format!(r#"[{{"headRefOid":"{oid}"}}]"#);

    // Act
    let refused = fx
        .hwo_cmd(&fx.repo, &["delete", &id(&stale)])
        .env("GH_PRS", prs(&old_tip))
        .output()
        .unwrap();
    let deleted = fx
        .hwo_cmd(&fx.repo, &["delete", &id(&merged)])
        .env("GH_PRS", prs(&tip))
        .output()
        .unwrap();

    // Assert
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(stdout_json(&deleted)["branch_removed"], merged["branch"]);
}

#[test]
fn gh_failure_in_delete_hints_force() {
    // Arrange
    let fx = Fixture::new();
    let report = fx.create_session();
    fx.commit(Path::new(report["worktree"].as_str().unwrap()), "work");

    // Act
    let out = fx
        .hwo_cmd(&fx.repo, &["delete", &id(&report)])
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
fn create_excludes_worktrees_once_when_not_ignored() {
    // Arrange
    let fx = Fixture::new();
    fs::remove_file(fx.repo.join(".gitignore")).unwrap();

    // Act
    fx.create_session();
    fx.create_session();

    // Assert
    let exclude = fs::read_to_string(fx.repo.join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.matches(".worktrees/").count(), 1, "{exclude}");
    assert_eq!(fx.git(&fx.repo, &["status", "--porcelain"]), "D .gitignore");
}

#[test]
fn create_in_a_submodule_roots_worktrees_in_the_submodule() {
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
    let report = stdout_json(&fx.hwo_in(&sub, &["create"]));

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

#[test]
fn session_create_survives_sibling_prune_during_add() {
    // Arrange: the shim's scripted `worktree add` emulates the steal window —
    // a dangling-gitdir admin dir plus a real prune — and dies with the locked
    // fatal unless hwo holds the worktree lock around its add.
    let mut fx = Fixture::new();
    fx.with_prune_race_shim();

    // Act
    let report = stdout_json(&fx.hwo(&["create"]));

    // Assert: the session is usable.
    let id = id(&report);
    let worktree = fx.repo.join(format!(".worktrees/{id}"));
    assert!(worktree.join(".git").exists(), "{report:?}");
    let branches = fx.git(
        &fx.repo,
        &["branch", "--list", &format!("feat/session-{id}")],
    );
    assert!(
        branches.contains(&format!("feat/session-{id}")),
        "{branches}"
    );
    assert!(!fx.lock_dir().exists(), "lock released after create");
}

#[test]
fn stale_worktree_lock_is_taken_over_immediately() {
    // Arrange: a crashed session's lock, stamped well past the staleness threshold.
    let fx = Fixture::new();
    let lock = fx.lock_dir();
    fs::create_dir_all(&lock).unwrap();
    fs::write(lock.join("stamp"), "crashed").unwrap();
    let stamp = fs::OpenOptions::new()
        .write(true)
        .open(lock.join("stamp"))
        .unwrap();
    stamp
        .set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH))
        .unwrap();
    drop(stamp);

    // Act
    let report = stdout_json(&fx.hwo(&["create"]));

    // Assert: takeover succeeded and the lock is released again.
    assert!(fx.repo.join(format!(".worktrees/{}", id(&report))).exists());
    assert!(!lock.exists(), "lock released after create");
}

#[test]
fn fresh_worktree_lock_times_out_with_exit_three() {
    // Arrange: a live lock held by another session. The bounded wait costs the
    // full LOCK_WAIT (about 10s) before the exit-3 failure.
    let fx = Fixture::new();
    let lock = fx.lock_dir();
    fs::create_dir_all(&lock).unwrap();
    fs::write(lock.join("stamp"), "held").unwrap();

    // Act
    let out = fx.hwo(&["create"]);

    // Assert: bounded failure naming the lock, and the live lock is not stolen.
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("hwo-lock"),
        "hint must name the lock: {stderr}"
    );
    assert!(lock.exists(), "a live lock must not be stolen");
    let _ = fs::remove_dir_all(&lock);
}

#[test]
fn worktree_lock_released_after_create_completes() {
    // Arrange
    let fx = Fixture::new();
    let lock = fx.lock_dir();

    // Act: a successful create.
    let report = stdout_json(&fx.hwo(&["create"]));
    let _ = id(&report);

    // Assert: the Drop guard released the lock.
    assert!(!lock.exists(), "lock released after a successful create");

    // Act: a failing create (post-checkout hook kills the add under the lock).
    let hook = fx.repo.join(".git/hooks/post-checkout");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let out = fx.hwo(&["create"]);

    // Assert: still released, so the next create acquires immediately.
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert!(!lock.exists(), "lock released after a failing create");
    fs::remove_file(&hook).unwrap();
    stdout_json(&fx.hwo(&["create"]));
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo session delete` and its refusals.

use std::fs;

use serde_json::{Value, json};

use super::{Repo, Session, WorktreeLock, io_fail, rehint, resolve};
use crate::git::{gh, git, git_ok};
use crate::{Code, Outcome};

pub(super) fn delete(
    id: Option<u64>,
    force: bool,
    purge: bool,
    base: &str,
) -> Result<Value, Outcome> {
    let (repo, s) = resolve(id)?;
    let attached = s.attached();
    // A leftover directory git cannot read (admin dir pruned or deleted).
    let broken = !attached && s.worktree.exists();
    let head = s.current_branch(&repo, attached)?;
    if !force {
        guard(&repo, &s, attached, head.as_deref(), base)?;
    }
    if attached {
        let path = s.worktree.display().to_string();
        let mut args = vec!["worktree", "remove", path.as_str()];
        if force {
            args.push("--force");
        }
        git(&repo.root, &args)?;
    } else if broken {
        fs::remove_dir_all(&s.worktree).map_err(|e| io_fail(&s.worktree, &e))?;
        let _lock = WorktreeLock::acquire(&repo)?;
        git(&repo.root, &["worktree", "prune"])?;
    }
    let branch = head.filter(|b| b != base);
    if let Some(b) = &branch {
        git(&repo.root, &["branch", "-D", b])?;
    }
    remove_placeholder(&repo, &s, base)?;
    if purge && s.dir.exists() {
        fs::remove_dir_all(&s.dir).map_err(|e| io_fail(&s.dir, &e))?;
    }
    Ok(json!({
        "session": s.id.to_string(),
        "worktree_removed": attached || broken,
        "branch_removed": branch,
        "purged": purge,
    }))
}

/// Deletes the `feat/session-<id>` branch `create` created, left behind when the worktree moved
/// to another branch; kept when `origin/<base>` does not contain its tip.
fn remove_placeholder(repo: &Repo, s: &Session, base: &str) -> Result<(), Outcome> {
    let local = format!("refs/heads/{}", s.branch);
    let origin = format!("refs/remotes/origin/{base}");
    if s.branch != base
        && repo.branch_exists(&s.branch)?
        && git_ok(
            &repo.root,
            &["merge-base", "--is-ancestor", &local, &origin],
        )?
    {
        git(&repo.root, &["branch", "-D", &s.branch])?;
    }
    Ok(())
}

/// Refuses (exit 1) a delete that would lose work: a broken or dirty worktree, a detached
/// HEAD no branch or `origin/<base>` contains, or an unmerged branch.
fn guard(
    repo: &Repo,
    s: &Session,
    attached: bool,
    head: Option<&str>,
    base: &str,
) -> Result<(), Outcome> {
    let retry = format!("or rerun `hwo session delete --session {} --force`", s.id);
    let wt = s.worktree.display();
    if !attached && s.worktree.exists() {
        return Err(Outcome::fail(
            Code::Decision,
            format!("{wt} is not a readable git worktree"),
            format!("copy out any work from {wt}, {retry}"),
        ));
    }
    if attached && !git(&s.worktree, &["status", "--porcelain"])?.is_empty() {
        return Err(Outcome::fail(
            Code::Decision,
            format!("worktree {wt} has uncommitted changes"),
            format!("commit or stash them, {retry}"),
        ));
    }
    guard_head(repo, s, attached, head, base, &retry)
}

/// `guard` past the worktree checks: `origin/<base>` must exist, then HEAD's commits must
/// be reachable from a branch or `origin/<base>`, and a branch other than `base` merged.
fn guard_head(
    repo: &Repo,
    s: &Session,
    attached: bool,
    head: Option<&str>,
    base: &str,
    retry: &str,
) -> Result<(), Outcome> {
    let origin = format!("refs/remotes/origin/{base}");
    if !git_ok(&repo.root, &["show-ref", "--verify", "--quiet", &origin])? {
        return Err(Outcome::fail(
            Code::Invalid,
            format!("origin/{base} does not exist"),
            format!(
                "pass the branch the session merges into, e.g. `--base main`, or run `git fetch origin {base}`"
            ),
        ));
    }
    let wt = s.worktree.display();
    let refs = ["for-each-ref", "--contains", "HEAD", "refs/heads", &origin];
    let (error, hint) = match head {
        None if attached && git(&s.worktree, &refs)?.is_empty() => (
            format!("detached HEAD in {wt} has commits no branch or origin/{base} contains"),
            format!("keep them with `git -C {wt} switch -c <branch>`, {retry}"),
        ),
        Some(b) if b != base && !merged(repo, b, &origin, retry)? => (
            format!("branch {b} is not merged into origin/{base}"),
            format!("merge its pull request first, {retry}"),
        ),
        _ => return Ok(()),
    };
    Err(Outcome::fail(Code::Decision, error, hint))
}

/// Merged when `origin/<base>` contains the branch, or (squash merges) gh reports a
/// merged PR whose head commit is the local branch tip.
fn merged(repo: &Repo, branch: &str, origin: &str, retry: &str) -> Result<bool, Outcome> {
    let local = format!("refs/heads/{branch}");
    if git_ok(&repo.root, &["merge-base", "--is-ancestor", &local, origin])? {
        return Ok(true);
    }
    let tip = git(&repo.root, &["rev-parse", &local])?;
    let args = [
        "pr",
        "list",
        "--head",
        branch,
        "--state",
        "merged",
        "--json",
        "headRefOid",
    ];
    let prs = gh(&repo.root, &args).map_err(|e| {
        rehint(e, format!("`gh pr list` checks for a squash-merged PR of {branch}: run `gh auth status` and fix gh, {retry}"))
    })?;
    let prs: Value = serde_json::from_str(&prs).unwrap_or(Value::Null);
    Ok(prs
        .as_array()
        .is_some_and(|prs| prs.iter().any(|pr| pr["headRefOid"] == tip.as_str())))
}

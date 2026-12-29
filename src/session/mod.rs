// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo session`: create, resume, list, delete (SPEC §5).

mod delete;
mod lock;
mod repo;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Subcommand;
use serde_json::{Value, json};

use crate::git::{gh, git, git_ok};
use crate::{Code, Outcome};

use delete::delete;
use lock::WorktreeLock;
use repo::phase;
pub use repo::{Repo, Session, resolve};

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    verb: Verb,
}

#[derive(Subcommand)]
enum Verb {
    /// Create a worktree, branch and session dir from origin/<base>
    #[command(
        after_help = "Example: hwo session create --base main --task 'Add a --json flag to list'"
    )]
    Create {
        /// Branch to start from (fetched from origin)
        #[arg(long, default_value = "main", value_parser = branch_name)]
        base: String,
        /// Issue to snapshot into issue-<N>.json (repeatable)
        #[arg(long = "issue")]
        issues: Vec<u64>,
        /// Task text, stored as task.md and sent by the gates (for work without an issue)
        #[arg(long)]
        task: Option<String>,
    },
    /// Reattach a session's worktree and branch as-is, never resetting
    #[command(after_help = "Example: hwo session resume --session 1766170000")]
    Resume {
        /// Session id; inferred when the cwd is inside .worktrees/<id>
        id: Option<u64>,
        /// Session id (same as the positional form)
        #[arg(long, conflicts_with = "id")]
        session: Option<u64>,
    },
    /// List sessions with worktree presence, branch, phase and pr_url
    #[command(after_help = "Example: hwo session list")]
    List,
    /// Remove a session's worktree and branch
    #[command(after_help = "Example: hwo session delete --session 1766170000 --purge")]
    Delete {
        /// Session id; inferred when the cwd is inside .worktrees/<id>
        id: Option<u64>,
        /// Session id (same as the positional form)
        #[arg(long, conflicts_with = "id")]
        session: Option<u64>,
        /// Skip the refusals: dirty, broken or unmerged worktree, unreachable detached HEAD, missing origin/<base>
        #[arg(long)]
        force: bool,
        /// Also delete the session dir
        #[arg(long)]
        purge: bool,
        /// Branch the session merges into; never deleted
        #[arg(long, default_value = "main", value_parser = branch_name)]
        base: String,
    },
}

/// Runs one `hwo session` verb.
pub fn run(args: Args) -> Outcome {
    let result = match args.verb {
        Verb::Create { base, issues, task } => create(&base, &issues, task.as_deref()),
        Verb::Resume { id, session } => resume(id.or(session)),
        Verb::List => list(),
        Verb::Delete {
            id,
            session,
            force,
            purge,
            base,
        } => delete(id.or(session), force, purge, &base),
    };
    result.map_or_else(|fail| fail, |report| Outcome::Report(Code::Ok, report))
}

/// Rejects a `--base` that git would read as an option (`--upload-pack=...`).
fn branch_name(value: &str) -> Result<String, String> {
    if value.is_empty() || value.starts_with('-') {
        return Err(
            "a branch name cannot be empty or start with '-'; pass e.g. `--base main`".into(),
        );
    }
    Ok(value.to_string())
}

/// Ids tried per `create` before giving up, so a persistent failure cannot loop.
const MAX_IDS: u64 = 32;

fn create(base: &str, issues: &[u64], task: Option<&str>) -> Result<Value, Outcome> {
    if task.is_some_and(|t| t.trim().is_empty()) {
        return Err(Outcome::fail(
            Code::Invalid,
            "--task is blank",
            "pass the task text, e.g. `--task 'Fix the login redirect'`",
        ));
    }
    let repo = Repo::discover()?;
    {
        let _lock = WorktreeLock::acquire(&repo)?;
        git(&repo.root, &["worktree", "prune"])?;
    }
    fetch(&repo, base)?;
    // Snapshot before any worktree exists so a gh failure leaves nothing behind.
    let snapshots = issues
        .iter()
        .map(|n| {
            let args = [
                "issue",
                "view",
                &n.to_string(),
                "--json",
                "number,title,body,url",
            ];
            gh(&repo.root, &args).map(|body| (n, body))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let session = {
        let _lock = WorktreeLock::acquire(&repo)?;
        add_worktree(&repo, &format!("origin/{base}"))?
    };
    exclude_worktrees(&repo)?;
    fs::create_dir_all(&session.dir).map_err(|e| io_fail(&session.dir, &e))?;
    for (n, body) in snapshots {
        let path = session.dir.join(format!("issue-{n}.json"));
        fs::write(&path, body).map_err(|e| io_fail(&path, &e))?;
    }
    if let Some(task) = task {
        let path = session.dir.join("task.md");
        fs::write(&path, task).map_err(|e| io_fail(&path, &e))?;
    }
    Ok(session.report(Some(&session.branch), issues))
}

/// `git fetch origin <base>`; a ref-lock error from a concurrent `create` counts as fetched.
fn fetch(repo: &Repo, base: &str) -> Result<(), Outcome> {
    let tracking = format!("refs/remotes/origin/{base}");
    match git(&repo.root, &["fetch", "origin", base]) {
        Err(Outcome::Fail { error, .. })
            if error.contains("cannot lock ref")
                && git_ok(&repo.root, &["show-ref", "--verify", "--quiet", &tracking])? =>
        {
            Ok(())
        }
        other => other.map(drop),
    }
}

/// Claims the first free id from now (no worktree, no branch) by creating its
/// `.git/hwo/<id>` dir atomically, then creates its branch and worktree. A failed
/// add removes the worktree, branch, and claimed dir it may have left.
fn add_worktree(repo: &Repo, start: &str) -> Result<Session, Outcome> {
    let first = unix_now();
    let parent = repo.common.join("hwo");
    if !parent.exists() {
        fs::create_dir_all(&parent).map_err(|e| io_fail(&parent, &e))?;
    }
    for id in first..first + MAX_IDS {
        let s = repo.session(id);
        let branch_ref = format!("refs/heads/{}", s.branch);
        if s.worktree.exists()
            || git_ok(
                &repo.root,
                &["show-ref", "--verify", "--quiet", &branch_ref],
            )?
        {
            continue; // id taken by a worktree or a stale branch
        }
        match fs::create_dir(&s.dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue, // id taken
            Err(e) => return Err(io_fail(&s.dir, &e)),
        }
        if let Err(e) = git(&repo.root, &["branch", "--no-track", &s.branch, start]) {
            let _ = fs::remove_dir_all(&s.dir);
            return Err(e);
        }
        let path = s.worktree.display().to_string();
        if let Err(e) = git(&repo.root, &["worktree", "add", &path, &s.branch]) {
            // Best effort: the add may fail after checkout (e.g. a failing post-checkout hook).
            let _ = git(&repo.root, &["worktree", "remove", "--force", &path]);
            let _ = git(&repo.root, &["branch", "-D", &s.branch]);
            let _ = fs::remove_dir_all(&s.dir);
            let hint = format!(
                "make {} a writable directory (or remove it), then rerun `hwo session create`",
                repo.root.join(".worktrees").display()
            );
            return Err(rehint(e, hint));
        }
        return Ok(s);
    }
    Err(Outcome::fail(
        Code::Unavailable,
        format!("session ids {first}..{} are all taken", first + MAX_IDS),
        "remove stale sessions with `hwo session delete --session <id>`, then rerun",
    ))
}

/// Adds `.worktrees/` to `<git-common-dir>/info/exclude` unless an ignore rule covers it.
fn exclude_worktrees(repo: &Repo) -> Result<(), Outcome> {
    if git_ok(&repo.root, &["check-ignore", "-q", ".worktrees"])? {
        return Ok(());
    }
    let path = repo.common.join("info").join("exclude");
    fs::create_dir_all(repo.common.join("info"))
        .and_then(|()| OpenOptions::new().create(true).append(true).open(&path))
        .and_then(|mut f| f.write_all(b"\n.worktrees/\n"))
        .map_err(|e| io_fail(&path, &e))
}

fn resume(id: Option<u64>) -> Result<Value, Outcome> {
    let (repo, s) = resolve(id)?;
    // One critical section: the prune must not run inside a sibling's add window,
    // and the detached-path add must not lose its admin dir to a sibling prune.
    let _lock = WorktreeLock::acquire(&repo)?;
    git(&repo.root, &["worktree", "prune"])?;
    if !s.attached() {
        if !repo.branch_exists(&s.branch)? {
            return Err(Outcome::fail(
                Code::Invalid,
                format!(
                    "session {} has no worktree and no branch {}",
                    s.id, s.branch
                ),
                "start a fresh session with `hwo session create`",
            ));
        }
        let path = s.worktree.display().to_string();
        git(&repo.root, &["worktree", "add", &path, &s.branch])?;
    }
    drop(_lock);
    fs::create_dir_all(&s.dir).map_err(|e| io_fail(&s.dir, &e))?;
    let branch = s.current_branch(&repo, s.attached())?;
    Ok(s.report(branch.as_deref(), &s.issues()))
}

fn list() -> Result<Value, Outcome> {
    let repo = Repo::discover()?;
    let sessions = repo
        .ids()
        .into_iter()
        .map(|id| {
            let s = repo.session(id);
            let read = |name: &str| -> Value {
                fs::read_to_string(s.dir.join(name))
                    .ok()
                    .and_then(|text| serde_json::from_str(&text).ok())
                    .unwrap_or(Value::Null)
            };
            let attached = s.attached();
            Ok(json!({
                "session": id.to_string(),
                "worktree": attached,
                "branch": s.current_branch(&repo, attached)?,
                "phase": phase(&read("00-progress.json")),
                "pr_url": read("04-validation.json")["pr_url"],
            }))
        })
        .collect::<Result<Vec<_>, Outcome>>()?;
    Ok(json!({ "sessions": sessions }))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn cwd() -> Result<PathBuf, Outcome> {
    std::env::current_dir().map_err(|e| io_fail(Path::new("."), &e))
}

fn canonical(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
}

/// Replaces the generic hint of a failed git or gh call with the exact fix.
fn rehint(outcome: Outcome, hint: impl Into<String>) -> Outcome {
    match outcome {
        Outcome::Fail { code, error, .. } => Outcome::fail(code, error, hint),
        report => report,
    }
}

fn io_fail(path: &Path, e: &std::io::Error) -> Outcome {
    Outcome::fail(
        Code::Unavailable,
        format!("{}: {e}", path.display()),
        format!("check permissions on {}, then rerun", path.display()),
    )
}

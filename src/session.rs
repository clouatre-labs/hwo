// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo session`: new, resume, list, clean (SPEC §5).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Subcommand;
use serde_json::{Value, json};

use crate::git::{gh, git, git_ok};
use crate::{Code, Outcome};

/// Pipeline phases in order, as keyed in `00-progress.json`.
const PHASES: [&str; 6] = ["SETUP", "RESEARCH", "PLAN", "BUILD", "CHECK", "PR_REVIEW"];

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    verb: Verb,
}

#[derive(Subcommand)]
enum Verb {
    /// Create a worktree, branch and session dir from origin/<base>
    #[command(after_help = "Example: hwo session new --base main --issue 3")]
    New {
        /// Branch to start from (fetched from origin)
        #[arg(long, default_value = "main")]
        base: String,
        /// Issue to snapshot into issue-<N>.json (repeatable)
        #[arg(long = "issue")]
        issues: Vec<u64>,
    },
    /// Reattach a session's worktree and branch as-is, never resetting
    #[command(after_help = "Example: hwo session resume 1766170000")]
    Resume {
        /// Session id; inferred when the cwd is inside .worktrees/<id>
        id: Option<u64>,
    },
    /// List sessions with worktree presence, branch, phase and pr_url
    #[command(after_help = "Example: hwo session list")]
    List,
    /// Remove a session's worktree and branch
    #[command(after_help = "Example: hwo session clean 1766170000 --purge")]
    Clean {
        /// Session id; inferred when the cwd is inside .worktrees/<id>
        id: Option<u64>,
        /// Remove even when the worktree is dirty or the branch unmerged
        #[arg(long)]
        force: bool,
        /// Also delete the session dir
        #[arg(long)]
        purge: bool,
        /// Branch the session merges into
        #[arg(long, default_value = "main")]
        base: String,
    },
}

/// Runs one `hwo session` verb.
pub fn run(args: Args) -> Outcome {
    let result = match args.verb {
        Verb::New { base, issues } => new(&base, &issues),
        Verb::Resume { id } => resume(id),
        Verb::List => list(),
        Verb::Clean {
            id,
            force,
            purge,
            base,
        } => clean(id, force, purge, &base),
    };
    result.map_or_else(|fail| fail, |report| Outcome::Report(Code::Ok, report))
}

/// The repository: main worktree root and git common dir.
pub struct Repo {
    pub root: PathBuf,
    pub common: PathBuf,
}

/// Paths of one session (SPEC §4).
pub struct Session {
    pub id: u64,
    pub worktree: PathBuf,
    /// Placeholder branch `feat/session-<id>`; the worktree may have switched since.
    pub branch: String,
    pub dir: PathBuf,
}

impl Repo {
    /// Finds the repository containing the cwd.
    pub fn discover() -> Result<Repo, Outcome> {
        let common = git(
            &cwd()?,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let common = canonical(PathBuf::from(common));
        let root = common
            .parent()
            .map_or_else(|| common.clone(), Path::to_path_buf);
        Ok(Repo { root, common })
    }

    pub fn session(&self, id: u64) -> Session {
        Session {
            id,
            worktree: self.root.join(".worktrees").join(id.to_string()),
            branch: format!("feat/session-{id}"),
            dir: self.common.join("hwo").join(id.to_string()),
        }
    }

    /// Ids with a session dir or a `.worktrees/<id>` entry, ascending.
    fn ids(&self) -> BTreeSet<u64> {
        [self.common.join("hwo"), self.root.join(".worktrees")]
            .iter()
            .filter_map(|dir| fs::read_dir(dir).ok())
            .flatten()
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
            .collect()
    }

    fn branch_exists(&self, branch: &str) -> Result<bool, Outcome> {
        git_ok(
            &self.root,
            &["show-ref", "--quiet", &format!("refs/heads/{branch}")],
        )
    }
}

impl Session {
    /// Issue numbers with an `issue-<N>.json` snapshot, ascending.
    pub fn issues(&self) -> Vec<u64> {
        fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().into_string().ok()?;
                name.strip_prefix("issue-")?
                    .strip_suffix(".json")?
                    .parse()
                    .ok()
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn attached(&self) -> bool {
        self.worktree.join(".git").exists()
    }

    /// Branch checked out in the worktree, else the surviving placeholder branch.
    fn current_branch(&self, repo: &Repo) -> Result<Option<String>, Outcome> {
        if self.attached() {
            let branch = git(&self.worktree, &["branch", "--show-current"])?;
            return Ok(Some(branch).filter(|b| !b.is_empty()));
        }
        let exists = repo.branch_exists(&self.branch)?;
        Ok(exists.then(|| self.branch.clone()))
    }

    fn report(&self, repo: &Repo, issues: &[u64]) -> Result<Value, Outcome> {
        Ok(json!({
            "session": self.id,
            "worktree": self.worktree.display().to_string(),
            "branch": self.current_branch(repo)?,
            "dir": self.dir.display().to_string(),
            "issues": issues,
        }))
    }
}

/// Resolves `--session <id>`, else the id inferred from the cwd; unknown ids exit 2.
pub fn resolve(id: Option<u64>) -> Result<(Repo, Session), Outcome> {
    let repo = Repo::discover()?;
    let known = repo.ids();
    let listed = known
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let hint = if known.is_empty() {
        "no sessions exist; start one with `hwo session new`".to_string()
    } else {
        format!("known sessions: {listed}; pass one of them or run `hwo session list`")
    };
    let Some(id) = id.or_else(|| infer_id(&canonical(cwd().ok()?), &repo.root)) else {
        return Err(invalid(
            "no session id given and the cwd is not inside .worktrees/<id>".to_string(),
            hint,
        ));
    };
    if !known.contains(&id) {
        return Err(invalid(format!("unknown session {id}"), hint));
    }
    let session = repo.session(id);
    Ok((repo, session))
}

/// Session id when `cwd` is `<root>/.worktrees/<id>` or below it.
fn infer_id(cwd: &Path, root: &Path) -> Option<u64> {
    let rest = cwd.strip_prefix(root.join(".worktrees")).ok()?;
    rest.components().next()?.as_os_str().to_str()?.parse().ok()
}

/// Current phase: the first phase of `00-progress.json` not marked `done`.
fn phase(progress: &Value) -> Value {
    if !progress["phases"].is_object() {
        return Value::Null;
    }
    let pending = PHASES
        .iter()
        .find(|p| progress["phases"][**p] != "done")
        .unwrap_or(&"COMPLETE");
    json!(pending)
}

fn new(base: &str, issues: &[u64]) -> Result<Value, Outcome> {
    let repo = Repo::discover()?;
    git(&repo.root, &["worktree", "prune"])?;
    git(&repo.root, &["fetch", "origin", base, "--prune"])?;
    // Snapshot before any worktree exists so a gh failure leaves nothing behind.
    let snapshots = issues
        .iter()
        .map(|n| {
            let n_str = n.to_string();
            gh(
                &repo.root,
                &["issue", "view", &n_str, "--json", "number,title,body,url"],
            )
            .map(|body| (n, body))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let taken = |s: &Session| -> Result<bool, Outcome> {
        Ok(s.worktree.exists() || s.dir.exists() || repo.branch_exists(&s.branch)?)
    };
    let start = format!("origin/{base}");
    let mut id = unix_now();
    let session = loop {
        let s = repo.session(id);
        if !taken(&s)? {
            let path = s.worktree.display().to_string();
            match git(
                &repo.root,
                &["worktree", "add", "-b", &s.branch, &path, &start],
            ) {
                Ok(_) => break s,
                // Lost a race to a concurrent `new`: take the next id.
                Err(_) if taken(&s)? => {}
                Err(fail) => return Err(fail),
            }
        }
        id += 1;
    };
    fs::create_dir_all(&session.dir).map_err(|e| io_fail(&session.dir, &e))?;
    for (n, body) in snapshots {
        let path = session.dir.join(format!("issue-{n}.json"));
        fs::write(&path, body).map_err(|e| io_fail(&path, &e))?;
    }
    session.report(&repo, issues)
}

fn resume(id: Option<u64>) -> Result<Value, Outcome> {
    let (repo, s) = resolve(id)?;
    git(&repo.root, &["worktree", "prune"])?;
    if !s.attached() {
        if !repo.branch_exists(&s.branch)? {
            return Err(invalid(
                format!(
                    "session {} has no worktree and no branch {}",
                    s.id, s.branch
                ),
                "start a fresh session with `hwo session new`".to_string(),
            ));
        }
        let path = s.worktree.display().to_string();
        git(&repo.root, &["worktree", "add", &path, &s.branch])?;
    }
    fs::create_dir_all(&s.dir).map_err(|e| io_fail(&s.dir, &e))?;
    s.report(&repo, &s.issues())
}

fn list() -> Result<Value, Outcome> {
    let repo = Repo::discover()?;
    let sessions = repo
        .ids()
        .into_iter()
        .map(|id| {
            let s = repo.session(id);
            let progress: Value = fs::read_to_string(s.dir.join("00-progress.json"))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or(Value::Null);
            Ok(json!({
                "session": id,
                "worktree": s.attached(),
                "branch": s.current_branch(&repo)?,
                "phase": phase(&progress),
                "pr_url": progress["pr_url"],
            }))
        })
        .collect::<Result<Vec<_>, Outcome>>()?;
    Ok(json!({ "sessions": sessions }))
}

fn clean(id: Option<u64>, force: bool, purge: bool, base: &str) -> Result<Value, Outcome> {
    let (repo, s) = resolve(id)?;
    let attached = s.attached();
    let branch = s.current_branch(&repo)?;
    let retry = format!("or rerun `hwo session clean {} --force`", s.id);
    if !force && attached && !git(&s.worktree, &["status", "--porcelain"])?.is_empty() {
        return Err(refused(
            format!("worktree {} has uncommitted changes", s.worktree.display()),
            format!("commit or stash them, {retry}"),
        ));
    }
    if let Some(b) = branch.as_deref().filter(|_| !force)
        && !merged(&repo, b, base)?
    {
        return Err(refused(
            format!("branch {b} is not merged into origin/{base}"),
            format!("merge its pull request first, {retry}"),
        ));
    }
    if attached {
        let path = s.worktree.display().to_string();
        let mut args = vec!["worktree", "remove", path.as_str()];
        if force {
            args.push("--force");
        }
        git(&repo.root, &args)?;
    }
    if let Some(b) = &branch {
        git(&repo.root, &["branch", "-D", b])?;
    }
    if purge && s.dir.exists() {
        fs::remove_dir_all(&s.dir).map_err(|e| io_fail(&s.dir, &e))?;
    }
    Ok(json!({
        "session": s.id,
        "worktree_removed": attached,
        "branch_removed": branch,
        "purged": purge,
    }))
}

/// Merged when `origin/<base>` contains the branch, or (squash merges) gh reports a merged PR.
fn merged(repo: &Repo, branch: &str, base: &str) -> Result<bool, Outcome> {
    let origin = format!("origin/{base}");
    if git_ok(
        &repo.root,
        &["merge-base", "--is-ancestor", branch, &origin],
    )? {
        return Ok(true);
    }
    let prs = gh(
        &repo.root,
        &[
            "pr", "list", "--head", branch, "--state", "merged", "--json", "number",
        ],
    )?;
    Ok(prs != "[]")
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

fn invalid(error: String, hint: String) -> Outcome {
    Outcome::Fail {
        code: Code::Invalid,
        error,
        hint,
    }
}

fn refused(error: String, hint: String) -> Outcome {
    Outcome::Fail {
        code: Code::Decision,
        error,
        hint,
    }
}

fn io_fail(path: &Path, e: &std::io::Error) -> Outcome {
    Outcome::Fail {
        code: Code::Unavailable,
        error: format!("{}: {e}", path.display()),
        hint: format!("check permissions on {}, then rerun", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infer_id_reads_the_worktree_component() {
        // Arrange
        let root = Path::new("/repo");

        // Act
        let id = infer_id(Path::new("/repo/.worktrees/42/src/deep"), root);

        // Assert
        assert_eq!(id, Some(42));
    }

    #[test]
    fn infer_id_is_none_outside_worktrees() {
        // Arrange
        let root = Path::new("/repo");

        // Act / Assert
        assert_eq!(infer_id(Path::new("/repo/src"), root), None);
        assert_eq!(infer_id(Path::new("/repo/.worktrees/abc"), root), None);
        assert_eq!(infer_id(Path::new("/repo/.worktrees"), root), None);
    }

    #[test]
    fn phase_is_first_phase_not_done() {
        // Arrange
        let progress =
            json!({"phases": {"SETUP": "done", "RESEARCH": "done", "PLAN": "in_progress"}});

        // Act / Assert
        assert_eq!(phase(&progress), json!("PLAN"));
    }

    #[test]
    fn phase_is_complete_when_all_done_and_null_without_progress() {
        // Arrange
        let done: serde_json::Map<String, Value> = PHASES
            .iter()
            .map(|p| (p.to_string(), json!("done")))
            .collect();

        // Act / Assert
        assert_eq!(phase(&json!({ "phases": done })), json!("COMPLETE"));
        assert_eq!(phase(&Value::Null), Value::Null);
    }
}

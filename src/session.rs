// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `hwo session`: create, resume, list, delete (SPEC §5).

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
    /// Finds the repository containing the cwd; the root is the main worktree's top level.
    /// A cwd inside `.git` or a bare checkout has no top level (`--show-toplevel` fails),
    /// so the git dirs are resolved without it and the root is derived from them.
    pub fn discover() -> Result<Repo, Outcome> {
        let dir = cwd()?;
        if let Ok(out) = git(
            &dir,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-dir",
                "--git-common-dir",
                "--show-toplevel",
            ],
        ) {
            let paths: Vec<PathBuf> = out.lines().map(|l| canonical(l.into())).collect();
            let [git_dir, common, top] = <[PathBuf; 3]>::try_from(paths).map_err(|_| {
                Outcome::fail(
                    Code::Unavailable,
                    format!("unexpected `git rev-parse` output: {out}"),
                    "upgrade git to 2.31 or later, then rerun",
                )
            })?;
            // In a linked worktree: core.worktree (submodules) names the main one, else parent of .git.
            let root = if git_dir == common {
                top
            } else if let Ok(top) = git(&common, &["rev-parse", "--show-toplevel"]) {
                canonical(top.into())
            } else {
                common
                    .parent()
                    .map_or_else(|| common.clone(), Path::to_path_buf)
            };
            return Ok(Repo { root, common });
        }
        let out = git(
            &dir,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-dir",
                "--git-common-dir",
            ],
        )
        .map_err(|e| {
            let hint = "the cwd is not inside a git worktree; cd into the repository (or one of its worktrees) or pass --session <id>, then rerun";
            rehint(e, hint)
        })?;
        let paths: Vec<PathBuf> = out.lines().map(|l| canonical(l.into())).collect();
        let [_git_dir, common] = <[PathBuf; 2]>::try_from(paths).map_err(|_| {
            Outcome::fail(
                Code::Unavailable,
                format!("unexpected `git rev-parse` output: {out}"),
                "upgrade git to 2.31 or later, then rerun",
            )
        })?;
        // Bare: the common dir is the root; otherwise it is `<root>/.git`.
        let bare = matches!(
            git_ok(&dir, &["rev-parse", "--is-bare-repository"]),
            Ok(true)
        );
        let root = if bare {
            common.clone()
        } else {
            common
                .parent()
                .map_or_else(|| common.clone(), Path::to_path_buf)
        };
        Ok(Repo { root, common })
    }

    /// Session id inferred from the cwd.
    pub fn current_id(&self) -> Option<u64> {
        infer_id(&canonical(cwd().ok()?), &self.root)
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
        let local = format!("refs/heads/{branch}");
        git_ok(&self.root, &["show-ref", "--quiet", &local])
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

    /// The `task.md` text, when the session was started with `--task`.
    pub fn task(&self) -> Option<String> {
        fs::read_to_string(self.dir.join("task.md")).ok()
    }

    /// The worktree exists and git can read it (its admin dir is intact).
    fn attached(&self) -> bool {
        self.worktree.join(".git").exists()
            && git_ok(&self.worktree, &["rev-parse", "--git-dir"]).unwrap_or(false)
    }

    /// Branch checked out in the worktree (None when detached), else the surviving placeholder.
    fn current_branch(&self, repo: &Repo, attached: bool) -> Result<Option<String>, Outcome> {
        if attached {
            let branch = git(&self.worktree, &["branch", "--show-current"])?;
            return Ok(Some(branch).filter(|b| !b.is_empty()));
        }
        let exists = repo.branch_exists(&self.branch)?;
        Ok(exists.then(|| self.branch.clone()))
    }

    fn report(&self, branch: Option<&str>, issues: &[u64]) -> Value {
        json!({
            "session": self.id.to_string(),
            "worktree": self.worktree.display().to_string(),
            "branch": branch,
            "dir": self.dir.display().to_string(),
            "issues": issues,
        })
    }
}

/// Resolves `--session <id>`, else the id inferred from the cwd; unknown ids exit 2.
pub fn resolve(id: Option<u64>) -> Result<(Repo, Session), Outcome> {
    let repo = Repo::discover()?;
    let known = repo.ids();
    let ids: Vec<String> = known.iter().map(u64::to_string).collect();
    let listed = ids.join(", ");
    let hint = if known.is_empty() {
        "no sessions exist; start one with `hwo session create`".to_string()
    } else {
        format!("known sessions: {listed}; pass one with --session <id> or run `hwo session list`")
    };
    let Some(id) = id.or_else(|| repo.current_id()) else {
        return Err(Outcome::fail(
            Code::Invalid,
            "no session id given and the cwd is not inside .worktrees/<id>",
            hint,
        ));
    };
    if !known.contains(&id) {
        return Err(Outcome::fail(
            Code::Invalid,
            format!("unknown session {id}"),
            hint,
        ));
    }
    let session = repo.session(id);
    Ok((repo, session))
}

/// Session id when `cwd` is `<root>/.worktrees/<id>` or below it.
fn infer_id(cwd: &Path, root: &Path) -> Option<u64> {
    let rest = cwd.strip_prefix(root.join(".worktrees")).ok()?;
    rest.components().next()?.as_os_str().to_str()?.parse().ok()
}

/// Current phase: the first phase of `00-progress.json` not marked `done` or `skipped`.
fn phase(progress: &Value) -> Value {
    if !progress["phases"].is_object() {
        return Value::Null;
    }
    let pending = PHASES
        .iter()
        .find(|p| !matches!(progress["phases"][**p].as_str(), Some("done" | "skipped")))
        .unwrap_or(&"COMPLETE");
    json!(pending)
}

/// Ids tried per `create` before giving up, so a persistent failure cannot loop.
const MAX_IDS: u64 = 32;

/// Longest a session waits for a sibling holding the worktree lock before failing.
const LOCK_WAIT: Duration = Duration::from_secs(10);
/// Pause between attempts to create the worktree lock while a sibling holds it.
const LOCK_POLL: Duration = Duration::from_millis(25);
/// A lock older than this belongs to a crashed process and may be taken over.
const LOCK_STALE: Duration = Duration::from_secs(600);

/// Serializes `git worktree prune` against in-flight `git worktree add` calls: a
/// sibling prune must not delete an add's half-created admin dir before git writes
/// its transient `locked` guard. Acquired with create-new semantics (one holder
/// wins), released best-effort on Drop, including on early returns and panics.
/// Lives beside `hwo/` under the common dir so acquisition needs no parent dir.
struct WorktreeLock(PathBuf);

impl WorktreeLock {
    /// Blocks up to `LOCK_WAIT` for a sibling's critical section, takes over a
    /// crashed lock past `LOCK_STALE`, and fails with exit 3 on timeout.
    fn acquire(repo: &Repo) -> Result<Self, Outcome> {
        let dir = repo.common.join("hwo-lock");
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            match fs::create_dir(&dir) {
                Ok(()) => {
                    let _ = fs::write(dir.join("stamp"), unix_now().to_string());
                    return Ok(Self(dir));
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(io_fail(&dir, &e)),
            }
            if Self::stale(&dir) {
                let _ = fs::remove_dir_all(&dir);
            } else if Instant::now() >= deadline {
                return Err(Outcome::fail(
                    Code::Unavailable,
                    format!("another session holds the worktree lock {}", dir.display()),
                    format!(
                        "when the other session finishes, or if it crashed, remove {}, then rerun",
                        dir.display()
                    ),
                ));
            } else {
                std::thread::sleep(LOCK_POLL);
            }
        }
    }

    /// True when the lock's stamp (or the dir itself) is old enough to belong to
    /// a crashed process.
    fn stale(dir: &Path) -> bool {
        fs::metadata(dir.join("stamp"))
            .or_else(|_| fs::metadata(dir))
            .and_then(|m| m.modified())
            .ok()
            .is_some_and(|t| t.elapsed().unwrap_or_default() >= LOCK_STALE)
    }
}

impl Drop for WorktreeLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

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

fn delete(id: Option<u64>, force: bool, purge: bool, base: &str) -> Result<Value, Outcome> {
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

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Repository discovery, session paths and `--session` resolution.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{canonical, cwd, rehint};
use crate::git::{git, git_ok};
use crate::{Code, Outcome};

/// Pipeline phases in order, as keyed in `00-progress.json`.
const PHASES: [&str; 6] = ["SETUP", "RESEARCH", "PLAN", "BUILD", "CHECK", "PR_REVIEW"];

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
    pub(super) fn ids(&self) -> BTreeSet<u64> {
        [self.common.join("hwo"), self.root.join(".worktrees")]
            .iter()
            .filter_map(|dir| fs::read_dir(dir).ok())
            .flatten()
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
            .collect()
    }

    pub(super) fn branch_exists(&self, branch: &str) -> Result<bool, Outcome> {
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
    pub(super) fn attached(&self) -> bool {
        self.worktree.join(".git").exists()
            && git_ok(&self.worktree, &["rev-parse", "--git-dir"]).unwrap_or(false)
    }

    /// Branch checked out in the worktree (None when detached), else the surviving placeholder.
    pub(super) fn current_branch(
        &self,
        repo: &Repo,
        attached: bool,
    ) -> Result<Option<String>, Outcome> {
        if attached {
            let branch = git(&self.worktree, &["branch", "--show-current"])?;
            return Ok(Some(branch).filter(|b| !b.is_empty()));
        }
        let exists = repo.branch_exists(&self.branch)?;
        Ok(exists.then(|| self.branch.clone()))
    }

    pub(super) fn report(&self, branch: Option<&str>, issues: &[u64]) -> Value {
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
pub(super) fn phase(progress: &Value) -> Value {
    if !progress["phases"].is_object() {
        return Value::Null;
    }
    let pending = PHASES
        .iter()
        .find(|p| !matches!(progress["phases"][**p].as_str(), Some("done" | "skipped")))
        .unwrap_or(&"COMPLETE");
    json!(pending)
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

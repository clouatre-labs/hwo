// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! The lock serializing `git worktree` calls across sessions.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{Repo, io_fail, unix_now};
use crate::{Code, Outcome};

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
pub(super) struct WorktreeLock(PathBuf);

impl WorktreeLock {
    /// Blocks up to `LOCK_WAIT` for a sibling's critical section, takes over a
    /// crashed lock past `LOCK_STALE`, and fails with exit 3 on timeout.
    pub(super) fn acquire(repo: &Repo) -> Result<Self, Outcome> {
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

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Decision log: jsonl append, tail read (SPEC §4).
//!
//! Field names match the coder skill's log (`stage`, `timestamp`, `issue`,
//! `gate_decision`, `fallback`, ...) so `scripts/coder-stats.sh` keeps working.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use anyhow::Context;
use serde_json::{Value, json};

use crate::git::git;
use crate::session::Repo;

/// Lines scanned for the tier streak, as the skill's `tail -n 500`.
pub const TAIL: usize = 500;

/// `${HWO_LOG_DIR:-${XDG_STATE_HOME:-~/.local/state}/hwo}/<host>.jsonl`.
pub fn path() -> PathBuf {
    let env = |key| {
        std::env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = env("HWO_LOG_DIR").unwrap_or_else(|| {
        env("XDG_STATE_HOME")
            .unwrap_or_else(|| env("HOME").unwrap_or_default().join(".local/state"))
            .join("hwo")
    });
    let host = gethostname::gethostname().to_string_lossy().into_owned();
    let short = host.split('.').next().filter(|h| !h.is_empty());
    dir.join(format!("{}.jsonl", short.unwrap_or("unknown")))
}

/// `owner/name` from a GitHub-style remote URL (https or scp-like ssh).
fn owner_name(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    let mut parts = url.rsplit(['/', ':']);
    let name = parts.next().filter(|s| !s.is_empty())?;
    let owner = parts.next().filter(|s| !s.is_empty())?;
    Some(format!("{owner}/{name}"))
}

/// `owner/name` from the origin remote, else the top-level directory name.
fn repo() -> Option<String> {
    let repo = Repo::discover().ok()?;
    git(&repo.root, &["remote", "get-url", "origin"])
        .ok()
        .and_then(|url| owner_name(&url))
        .or_else(|| Some(repo.root.file_name()?.to_string_lossy().into_owned()))
}

/// Appends `row` plus `timestamp`, `ts` (Unix seconds, read by
/// `coder-stats.sh` for its window) and `repo` as one `write` with `O_APPEND`.
pub fn append(mut row: Value) -> anyhow::Result<()> {
    let now = jiff::Timestamp::now();
    row["timestamp"] = json!(format!("{now:.0}"));
    row["ts"] = json!(now.as_second());
    row["repo"] = json!(repo());
    let path = path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    file.write_all(format!("{row}\n").as_bytes())
        .with_context(|| format!("cannot append to {}", path.display()))
}

/// Parsed rows of the last `n` lines; a missing file or malformed line is skipped.
pub fn tail(n: usize) -> Vec<Value> {
    let text = fs::read_to_string(path()).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..]
        .iter()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_name_parses_https_and_ssh_remotes() {
        // Arrange
        let urls = [
            "https://github.com/clouatre-labs/hwo.git",
            "git@github.com:clouatre-labs/hwo.git",
            "https://github.com/clouatre-labs/hwo/",
        ];

        // Act
        let parsed: Vec<_> = urls.iter().map(|u| owner_name(u)).collect();

        // Assert
        assert!(
            parsed
                .iter()
                .all(|p| p.as_deref() == Some("clouatre-labs/hwo"))
        );
    }

    #[test]
    fn owner_name_rejects_a_bare_name() {
        // Arrange / Act / Assert
        assert_eq!(owner_name("hwo"), None);
    }
}

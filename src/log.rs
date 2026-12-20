// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Decision log: jsonl append, tail read (SPEC §4).
//!
//! Field names match the coder skill's log (`stage`, `timestamp`, `issue`,
//! `gate_decision`, `fallback`, ...) so `scripts/coder-stats.sh` keeps working.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::git::git;
use crate::session::Repo;

/// Lines scanned for the tier streak, as the skill's `tail -n 500`.
pub const TAIL: usize = 500;
/// Bytes read from the end of the log for [`tail`]; fewer lines fail safe.
const TAIL_BYTES: u64 = 512 * 1024;

/// `${HWO_LOG_DIR:-${XDG_STATE_HOME:-~/.local/state}/hwo}/<host>.jsonl`;
/// `Err` when no absolute state dir is known (never a cwd-relative path).
pub fn path() -> io::Result<PathBuf> {
    let env = |key| {
        std::env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let state = || {
        (env("XDG_STATE_HOME").filter(|dir| dir.is_absolute()))
            .or_else(|| std::env::home_dir().map(|home| home.join(".local/state")))
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("hwo"))
    };
    let dir = (env("HWO_LOG_DIR").filter(|dir| dir.is_absolute()))
        .or_else(state)
        .ok_or_else(|| io::Error::other("no log dir: set HOME, XDG_STATE_HOME or HWO_LOG_DIR"))?;
    let host = gethostname::gethostname().to_string_lossy().into_owned();
    let short = host.split('.').next().filter(|h| !h.is_empty());
    Ok(dir.join(format!("{}.jsonl", short.unwrap_or("unknown"))))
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
fn label(repo: &Repo) -> Option<String> {
    git(&repo.root, &["remote", "get-url", "origin"])
        .ok()
        .and_then(|url| owner_name(&url))
        .or_else(|| Some(repo.root.file_name()?.to_string_lossy().into_owned()))
}

/// Appends `row` plus `timestamp`, `ts` (Unix seconds, read by
/// `coder-stats.sh` for its window) and `repo` as one `write` with `O_APPEND`.
pub fn append(mut row: Value, repo: Option<&Repo>) -> io::Result<()> {
    let now = jiff::Timestamp::now();
    row["timestamp"] = json!(format!("{now:.0}"));
    row["ts"] = json!(now.as_second());
    row["repo"] = json!(repo.and_then(label));
    let path = path()?;
    let write = || {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        file.write_all(format!("{row}\n").as_bytes())
    };
    write().map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("cannot append to {}: {e}", path.display()),
        )
    })
}

/// Parsed rows among the last `n` lines within the last 512 KiB; a missing
/// or unreadable file is empty and a malformed line is skipped.
pub fn tail(n: usize) -> Vec<Value> {
    let mut bytes = Vec::new();
    let read = path().and_then(File::open).and_then(|mut file| {
        let start = file.metadata()?.len().saturating_sub(TAIL_BYTES);
        file.seek(SeekFrom::Start(start))?;
        file.read_to_end(&mut bytes)?;
        Ok(start)
    });
    let Ok(start) = read else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    // Past the start, the first line may be cut: drop it.
    let lines: Vec<&str> = text.lines().skip(usize::from(start > 0)).collect();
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

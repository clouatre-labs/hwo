// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! `std::process::Command` wrappers for git and gh (SPEC §6).
//!
//! A missing or failing binary is an environment problem: exit 3 (SPEC §3).

use std::path::Path;
use std::process::{Command, Output};

use crate::{Code, Outcome};

fn exec(dir: &Path, program: &str, args: &[&str]) -> Result<Output, Outcome> {
    Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| {
            let error = format!("cannot run {program} in {}: {e}", dir.display());
            let hint =
                format!("install {program}, put it on PATH and run hwo inside a git repository");
            Outcome::fail(Code::Unavailable, error, hint)
        })
}

/// Runs `program args` in `dir` and returns its trimmed stdout; a non-zero exit fails with exit 3.
pub fn run(dir: &Path, program: &str, args: &[&str]) -> Result<String, Outcome> {
    let out = exec(dir, program, args)?;
    let command = format!("{program} {}", args.join(" "));
    if out.status.success() {
        return String::from_utf8(out.stdout)
            .map(|text| text.trim().to_string())
            .map_err(|_| {
                let error = format!("`{command}` printed a non-UTF-8 path");
                let hint = format!(
                    "move the repository to a path with only UTF-8 characters (now {}), then rerun",
                    dir.display()
                );
                Outcome::fail(Code::Unavailable, error, hint)
            });
    }
    let error = format!(
        "`{command}` failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let hint = format!(
        "run `{command}` in {} to see the cause, fix it, then rerun",
        dir.display()
    );
    Err(Outcome::fail(Code::Unavailable, error, hint))
}

/// Runs git and returns its trimmed stdout.
pub fn git(dir: &Path, args: &[&str]) -> Result<String, Outcome> {
    run(dir, "git", args)
}

/// Runs git for its exit status only (e.g. `show-ref --quiet`).
pub fn git_ok(dir: &Path, args: &[&str]) -> Result<bool, Outcome> {
    Ok(exec(dir, "git", args)?.status.success())
}

/// Runs gh and returns its trimmed stdout.
pub fn gh(dir: &Path, args: &[&str]) -> Result<String, Outcome> {
    run(dir, "gh", args)
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! hwo: agent sessions, JSON handoffs and Clef decision gates (SPEC §3).

mod clef;
mod gates;
mod git;
mod handoff;
mod log;
mod session;

use std::process::ExitCode;

use clap::{Parser, Subcommand, error::ErrorKind};
use serde_json::{Value, json};

/// Exit codes shared by every command (SPEC §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Code {
    /// ok / proceed
    Ok = 0,
    /// decision or refusal: gate stop, rework, defect, refused delete
    Decision = 1,
    /// invalid input: bad flags, unknown id, missing or invalid handoff
    Invalid = 2,
    /// environment unavailable: git or gh missing or failing, file system errors, judge model unreachable
    Unavailable = 3,
}

/// Result of one command: a JSON report on stdout or a `{error, hint}` on stderr.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Report(Code, Value),
    Fail {
        code: Code,
        error: String,
        hint: String,
    },
}

/// Rendered form of an [`Outcome`]: exactly one compact JSON line on one stream.
#[derive(Debug, PartialEq, Eq)]
pub struct Rendered {
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    pub code: u8,
}

impl Outcome {
    /// Builds a `Fail` outcome; `error` and `hint` accept `&str` or `String`.
    pub fn fail(code: Code, error: impl Into<String>, hint: impl Into<String>) -> Outcome {
        Outcome::Fail {
            code,
            error: error.into(),
            hint: hint.into(),
        }
    }

    pub fn render(&self) -> Rendered {
        match self {
            Outcome::Report(code, value) => Rendered {
                stdout: Some(value.to_string()),
                stderr: None,
                code: *code as u8,
            },
            Outcome::Fail { code, error, hint } => Rendered {
                stdout: None,
                stderr: Some(json!({ "error": error, "hint": hint }).to_string()),
                code: *code as u8,
            },
        }
    }

    fn emit(&self) -> ExitCode {
        let rendered = self.render();
        if let Some(line) = rendered.stdout {
            println!("{line}");
        }
        if let Some(line) = rendered.stderr {
            eprintln!("{line}");
        }
        ExitCode::from(rendered.code)
    }
}

#[derive(Parser)]
#[command(
    name = "hwo",
    version,
    about = "Agent sessions, JSON handoffs and Clef decision gates for coding agents",
    after_help = "Example: hwo session create --issue 3"
)]
struct Cli {
    #[command(subcommand)]
    noun: Noun,
}

#[derive(Subcommand)]
enum Noun {
    /// Agent sessions on git worktrees (e.g. `hwo session create --issue 3`)
    #[command(after_help = "Example: hwo session create --issue 3")]
    Session(session::Args),
    /// JSON handoffs between agents (e.g. `hwo handoff validate plan`)
    #[command(after_help = "Example: hwo handoff validate plan")]
    Handoff(handoff::Args),
    /// Clef decision gates (e.g. `hwo gate tier --proposed simple --files 2 --lines 40`)
    #[command(after_help = "Example: hwo gate tier --proposed simple --files 2 --lines 40")]
    Gate(gates::Args),
    /// Typed Clef answers about any state (e.g. `hwo judge question.json`)
    Judge(clef::JudgeArgs),
}

/// A clap usage error as one `{error, hint}`: clap's message, then its tips and usage line.
fn usage_error(err: &clap::Error) -> Outcome {
    let text = err.render().to_string();
    let first = text.lines().next().unwrap_or_default();
    let error = match err.kind() {
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => "missing subcommand",
        _ => first.trim_start_matches("error: "),
    };
    let mut hint: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter_map(|l| {
            l.strip_prefix("tip: ")
                .or((l.starts_with("Usage: ") || l.starts_with("[possible values: ")).then_some(l))
        })
        .collect();
    hint.push("For more information, try '--help'.");
    Outcome::fail(Code::Invalid, error, hint.join("; "))
}

fn main() -> ExitCode {
    log::mark_start();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) => {
            e.exit()
        }
        Err(e) => return usage_error(&e).emit(),
    };
    let outcome = match cli.noun {
        Noun::Session(args) => session::run(args),
        Noun::Handoff(args) => handoff::run(args),
        Noun::Gate(args) => gates::run(args),
        Noun::Judge(args) => clef::judge(&args),
    };
    outcome.emit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_renders_one_compact_line_on_stdout() {
        // Arrange
        let outcome = Outcome::Report(Code::Ok, json!({ "path": "a b", "stage": "plan" }));

        // Act
        let rendered = outcome.render();

        // Assert
        assert_eq!(
            rendered,
            Rendered {
                stdout: Some(r#"{"path":"a b","stage":"plan"}"#.to_string()),
                stderr: None,
                code: 0,
            }
        );
    }

    #[test]
    fn decision_report_keeps_stdout_and_exits_one() {
        // Arrange
        let outcome = Outcome::Report(Code::Decision, json!({ "decision": "stop" }));

        // Act
        let rendered = outcome.render();

        // Assert
        assert_eq!(rendered.code, 1);
        assert!(rendered.stderr.is_none());
    }

    #[test]
    fn fail_renders_error_and_hint_on_stderr() {
        // Arrange
        let outcome = Outcome::Fail {
            code: Code::Unavailable,
            error: "git not found".to_string(),
            hint: "install git".to_string(),
        };

        // Act
        let rendered = outcome.render();

        // Assert
        assert_eq!(
            rendered,
            Rendered {
                stdout: None,
                stderr: Some(r#"{"error":"git not found","hint":"install git"}"#.to_string()),
                code: 3,
            }
        );
    }

    #[test]
    fn fail_escapes_quotes_and_newlines_into_one_line() {
        // Arrange
        let outcome = Outcome::Fail {
            code: Code::Invalid,
            error: "bad \"field\"\nline two".to_string(),
            hint: "fix it".to_string(),
        };

        // Act
        let stderr = outcome.render().stderr.unwrap();

        // Assert
        assert!(!stderr.contains('\n'));
        let parsed: Value = serde_json::from_str(&stderr).unwrap();
        assert_eq!(parsed["error"], "bad \"field\"\nline two");
    }

    #[test]
    fn cli_definition_is_valid() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}

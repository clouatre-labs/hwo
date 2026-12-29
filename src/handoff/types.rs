// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Stage types behind the handoff schemas and validation.

use schemars::JsonSchema;
use serde::Deserialize;
use serde::de::IntoDeserializer;
use serde_json::{Map, Value};

#[derive(Default, JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseStatus {
    #[default]
    Pending,
    InProgress,
    Done,
    Skipped,
}

#[derive(Default, JsonSchema, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "SCREAMING_SNAKE_CASE")]
pub struct Phases {
    /// Worktree and session setup.
    setup: PhaseStatus,
    /// Scout and guard research.
    research: PhaseStatus,
    /// Plan written and gated.
    plan: PhaseStatus,
    /// Implementation and tests.
    build: PhaseStatus,
    /// Validation of the build.
    check: PhaseStatus,
    /// Pull request review.
    pr_review: PhaseStatus,
}

/// 00-progress.json, written by the orchestrator and read by its successors and coder-relay.
#[derive(JsonSchema, Deserialize)]
pub struct Progress {
    /// Session id.
    session_id: String,
    /// Status of each pipeline phase; absent means pending.
    phases: Phases,
    /// Exact next action for a successor.
    next_step: String,
    /// Relays so far; above 30 the successor asks the user.
    relay_count: u32,
    /// True when the orchestrator hands off to a successor.
    relay_ready: bool,
}

// serde's externally tagged unit variants otherwise admit `{"falsified": null}`.
fn plain_string<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(String::deserialize(d)?.into_deserializer())
}

fn non_empty<'de, D>(d: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s = String::deserialize(d)?;
    if s.is_empty() {
        return Err(serde::de::Error::custom("empty string"));
    }
    Ok(s)
}

#[derive(JsonSchema, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FactSource {
    Issue,
    Grounded,
}

#[derive(JsonSchema, Deserialize)]
pub struct Fact {
    /// What the fact is about.
    kind: String,
    /// The fact itself.
    #[serde(deserialize_with = "non_empty")]
    #[schemars(length(min = 1))]
    value: String,
    /// Is issue only when the value is word for word in the issue, else grounded.
    #[serde(deserialize_with = "plain_string")]
    source: FactSource,
}

#[derive(JsonSchema, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NeedVerdict {
    Sound,
    Diverges,
    Falsified,
}

#[derive(JsonSchema, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NowVerdict {
    Ready,
    Blocked,
}

#[derive(JsonSchema, Deserialize)]
pub struct Need {
    /// Verdict on the need.
    #[serde(deserialize_with = "plain_string")]
    verdict: NeedVerdict,
    /// One-sentence outcome, distinct from the issue's mechanism.
    outcome: String,
    /// Each item gives the location and what it shows, for example: src/cli.rs:40: the json flag is already parsed.
    evidence: Vec<String>,
    /// Who or what consumes the outcome; unstated fails the premise gate.
    consumer: String,
}

#[derive(JsonSchema, Deserialize)]
pub struct Now {
    /// Blocked only when something outside this change must land first; a gap this change can fill is ready.
    #[serde(deserialize_with = "plain_string")]
    verdict: NowVerdict,
    /// Repo facts the issue assumes, each marked verified or unverified.
    preconditions: Vec<String>,
}

#[derive(JsonSchema, Deserialize)]
pub struct Premise {
    /// Is the need real.
    need: Need,
    /// Can the change land now.
    now: Now,
}

/// 01a-research-scout.json, written by coder-scout.
#[derive(JsonSchema, Deserialize)]
pub struct Scout {
    /// Session id echoed from the orchestrator; optional.
    session_id: Option<String>,
    /// Chosen approach and why.
    recommendation: String,
    /// Conventions the change must follow.
    conventions: Vec<Value>,
    /// One paragraph on the repo layout.
    file_structure_summary: String,
    /// Premise verdicts for the premise gate.
    premise: Premise,
    /// Files worth reading, each with path, line_range and role; optional.
    #[serde(default)]
    relevant_files: Vec<Value>,
    /// Reusable implementation patterns found in the repo; optional.
    #[serde(default)]
    patterns: Vec<String>,
    /// Candidate approaches with name, description, pros, cons, complexity and files touched; optional.
    #[serde(default)]
    approaches: Vec<Value>,
    /// Test names and behaviors research already covers, each as name: behavior; may be empty.
    existing_coverage: Vec<String>,
}

#[derive(JsonSchema, Deserialize)]
pub struct IssueRisk {
    /// Better mechanism or outcome the issue forecloses, or none found.
    outcome_alternative: String,
    /// References backing the alternative; optional.
    #[serde(default)]
    evidence: Vec<String>,
}

#[derive(JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestGapTag {
    /// Behavior reachable through the documented entry point.
    HappyPath,
    /// Behavior only reachable at a boundary or in a corner.
    EdgeCase,
}

#[derive(JsonSchema, Deserialize)]
pub struct TestGap {
    /// Production function or component the behavior belongs to.
    function: String,
    /// Observable predicate the tests must show.
    predicate: String,
    /// Whether the behavior is a happy path or an edge case.
    tag: TestGapTag,
}

/// 01b-research-guard.json, written by coder-guard.
#[derive(JsonSchema, Deserialize)]
pub struct Guard {
    /// Session id echoed from the orchestrator; optional.
    session_id: Option<String>,
    /// Chosen approach and why.
    recommendation: String,
    /// Checks guard re-ran on scout findings, each with check and result; optional.
    #[serde(default)]
    scout_verification: Vec<Value>,
    /// Risk assessment per approach; each item names the approach with risk level, breaking changes, blast radius, dependency risk, test gaps, rollback difficulty and edge cases.
    risk_analysis: Vec<Value>,
    /// Overall safety rank of the chosen approach; optional.
    safety_ranking: Option<String>,
    /// Critical warnings for the plan.
    warnings: Vec<Value>,
    /// Risk in the issue's own ask.
    issue_risk: IssueRisk,
    /// Must and must-not rules the build inherits from guard; may be empty.
    implementation_constraints: Vec<String>,
    /// Test gaps scout missed; each item carries function, predicate and tag; may be empty.
    guard_test_gaps: Vec<TestGap>,
}

#[derive(Default, JsonSchema, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Complexity {
    #[default]
    Simple,
    Full,
}

#[derive(Default, JsonSchema, Deserialize)]
pub struct LineBudget {
    /// Maximum changed lines, tests included.
    total_max: u64,
}

// `complexity` and the full-tier fields below default when absent (the
// simple tier); `validate` re-checks them against `PLAN_FULL_KEYS` when `complexity`
// is `full` (not a doc comment: schemars reads `///` into the schema).
/// 02-plan.json, written by the orchestrator; the simple tier writes the first four fields only.
#[derive(JsonSchema, Deserialize)]
pub struct Plan {
    /// Session id.
    session_id: String,
    /// Absolute worktree path.
    worktree: String,
    /// Feature branch name.
    branch: String,
    /// Two or three sentence summary.
    overview: String,
    /// Tier; absent means simple.
    #[serde(default)]
    complexity: Complexity,
    /// Files to touch, each with path and line_range.
    #[serde(default)]
    files: Vec<Value>,
    /// Pages or routes to screenshot; empty for non-UI changes.
    #[serde(default)]
    visual: Vec<String>,
    /// Ordered implementation steps.
    #[serde(default)]
    steps: Vec<String>,
    /// Must and must-not rules for the build.
    #[serde(default)]
    implementation_constraints: Vec<String>,
    /// Test behaviors and existing coverage.
    #[serde(default)]
    test_strategy: Map<String, Value>,
    /// Risks carried over from the guard analysis.
    #[serde(default)]
    risks: Vec<String>,
    /// External facts with kind, value and source.
    #[serde(default)]
    external_facts: Vec<Fact>,
    /// Language, test command, linter and formatter.
    #[serde(default)]
    tooling: Map<String, Value>,
    /// Line budget for the change.
    #[serde(default)]
    line_budget: LineBudget,
    /// Conventional commit subject.
    #[serde(default)]
    commit_message: String,
    /// Chosen approach, reasoned from scout and guard.
    #[serde(default)]
    recommended_approach: String,
}

/// 03-build.json, written by coder-build.
#[derive(JsonSchema, Deserialize)]
pub struct Build {
    /// Session id echoed from the orchestrator; optional.
    session_id: Option<String>,
    /// Brief description of the change.
    summary: String,
    /// Files BUILD changed; CHECK stages exactly these.
    files_changed: Vec<String>,
    /// Test counts CHECK reads.
    test_results: TestResults,
}

#[derive(JsonSchema, Deserialize)]
pub struct TestResults {
    /// Tests that passed.
    passed: u64,
    /// Tests that failed.
    failed: u64,
    /// Tests skipped or ignored.
    skipped: u64,
}

#[derive(JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckVerdict {
    Pass,
    PassWithNotes,
    Fail,
}

/// 04-validation.json, written by coder-check.
#[derive(JsonSchema, Deserialize)]
pub struct Validation {
    /// Session id echoed from the orchestrator; optional.
    session_id: Option<String>,
    /// Overall verdict.
    #[serde(deserialize_with = "plain_string")]
    verdict: CheckVerdict,
    /// Summary of the validation.
    notes: String,
    /// When validation ran; optional.
    timestamp: Option<String>,
    /// Feature branch the validation ran on; optional.
    branch: Option<String>,
    /// Issues found; empty on a clean pass.
    issues: Vec<Value>,
    /// Pull request URL, null before one exists.
    pr_url: Option<String>,
    /// What BUILD must redo on a fail; one actionable item per failing check; required and non-empty only when the verdict is fail.
    retry_instructions: Option<String>,
    /// Requirements the plan promised, for the record; optional.
    #[serde(default)]
    plan_requirements: Vec<String>,
    /// Checks that ran, each with name, status and notes; optional.
    #[serde(default)]
    checks: Vec<Value>,
    /// Plan and guard constraints verified against the diff, each with constraint, status and notes; optional.
    #[serde(default)]
    constraints_verified: Vec<Value>,
    /// Count of security findings per severity; optional.
    #[serde(default)]
    security_summary: Map<String, Value>,
    /// Security findings, each with severity, pattern id, description, file path and line number; optional.
    #[serde(default)]
    security_findings: Vec<Value>,
    /// Changed-line counts against the plan budget; optional.
    #[serde(default)]
    line_count: Map<String, Value>,
}

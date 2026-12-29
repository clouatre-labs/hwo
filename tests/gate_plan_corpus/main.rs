// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

// The binary root lives in the gate_plan_corpus directory, so the shared
// module needs an explicit path back to the tree-wide tests/common/mod.rs.
#[path = "../common/mod.rs"]
mod common;
/// Corpus-derived pinning: the 23-plan hwo-eval rework corpus
/// (hwo-eval `lots/L01..L08` plus `experiments/plan-gate-labels`). Per
/// rework case, the current rule (judge `complete` softens a mechanical
/// `incomplete` only at signed margin >= 0.10; missing probabilities never
/// soften) decides as follows:
///
/// | plan      | corpus labels          | margin data       | current rule |
/// |-----------|------------------------|-------------------|--------------|
/// | L05/985   | true, harmless         | none (single noul)| rework (null)|
/// | L05/1101  | true, harmless         | none (single noul)| rework (null)|
/// | L05/1117  | true, harmless         | available         | proceed      |
/// | L06/1157  | 1 harmful (gh-124397)  | available         | rework       |
///
/// The three wrong sent-backs (L05/985, L05/1101, L05/1117) are avoided at
/// margin >= 0.10; 985 and 1101 are single-noul rows and stay excluded from
/// margin claims (null-margin reworks). All probabilities and noul values in
/// these fixtures are synthetic; they are not journal replays and journal
/// noul values are never cited as margins.
mod data;

use serde_json::{Value, json};

use common::{gate_with_mock, repo};
use data::CORPUS;

/// Fixture facts from `kind:value` corpus fields, all `issue`-sourced.
fn corpus_facts(fields: &[&str]) -> Value {
    json!(
        fields
            .iter()
            .map(|f| {
                let (kind, value) = f.split_once(':').unwrap();
                json!({"kind": kind, "value": value, "source": "issue"})
            })
            .collect::<Vec<_>>()
    )
}

/// Synthetic judge answers. `complete_hi` carries signed margin 0.24,
/// `complete_null` omits probabilities (null margin never softens), and
/// `incomplete_hi` is a confident `incomplete` (signed margin -0.24).
fn corpus_answers(judge: &str) -> Value {
    let completeness = match judge {
        "complete_hi" => json!({"choice": "complete",
            "probabilities": {"complete": 0.62, "incomplete": 0.38}}),
        "complete_null" => json!({"choice": "complete"}),
        "incomplete_hi" => json!({"choice": "incomplete",
            "probabilities": {"complete": 0.38, "incomplete": 0.62}}),
        other => panic!("unknown judge variant {other}"),
    };
    json!({"facts_traceable": {"type": "noul", "noul": 0.9}, "completeness": completeness})
}

#[test]
fn the_corpus_table_pins_a_current_rule_decision_for_each_of_the_23_plans() {
    for plan in CORPUS {
        // Arrange: mechanical incomplete, synthetic judge answer
        let (repo, logs) = repo(corpus_facts(plan.facts));
        let answers = corpus_answers(plan.judge);

        // Act
        let (code, report) = gate_with_mock(&repo, &logs, &answers);

        // Assert: key-by-key against the recorded current-rule outcome
        assert_eq!(report["proposal"], "incomplete", "{}", plan.id);
        assert_eq!(
            report["decision"], plan.decision,
            "{} ({})",
            plan.id, plan.src
        );
        assert_eq!(
            code,
            if plan.decision == "proceed" {
                Some(0)
            } else {
                Some(1)
            },
            "{}",
            plan.id
        );
        match plan.margin {
            Some(m) => {
                let got = report["margin"]
                    .as_f64()
                    .unwrap_or_else(|| panic!("null margin for {}", plan.id));
                assert!((got - m).abs() < 1e-9, "{}", plan.id);
            }
            None => assert_eq!(report["margin"], Value::Null, "{}", plan.id),
        }
        let choice = plan.judge.split('_').next().unwrap();
        assert_eq!(
            report["answers"]["completeness"]["choice"], choice,
            "{}",
            plan.id
        );
        assert_eq!(
            report["disagreement"],
            plan.judge == "complete_hi",
            "{}",
            plan.id
        );
        let offending: Vec<Value> = plan
            .facts
            .iter()
            .map(|f| {
                let (kind, value) = f.split_once(':').unwrap();
                json!({"kind": kind, "value": value, "source": "issue"})
            })
            .collect();
        assert_eq!(report["offending_facts"], json!(offending), "{}", plan.id);
    }
}

#[test]
fn a_true_and_harmless_corpus_fact_set_at_margin_at_least_threshold_proceeds() {
    // Arrange: the single-fact true-and-harmless fact-sets of the wrong
    // sent-backs L05/985 and L05/1117, judge complete at signed margin 0.24
    for (id, fields) in [
        (
            "L05/985",
            &["api_surface:derangements(iterable, r=None) -> Iterator[tuple[_T, ...]]"]
                as &[&str],
        ),
        (
            "L05/1117",
            &["api_surface:repeat keyword usable with iterator inputs"],
        ),
    ] {
        let (repo, logs) = repo(corpus_facts(fields));

        // Act
        let (code, report) = gate_with_mock(&repo, &logs, &corpus_answers("complete_hi"));

        // Assert: the wrong sent-back is avoided
        assert_eq!(code, Some(0), "{id}");
        assert_eq!(report["decision"], "proceed", "{id}");
        assert_eq!(report["disagreement"], true, "{id}");
        let margin = report["margin"].as_f64().unwrap();
        assert!((margin - 0.24).abs() < 1e-9, "{id}");
    }
}

#[test]
fn the_l06_1157_fact_set_with_the_unmerged_cpython_fact_is_still_sent_back() {
    // Arrange: the L06/1157 fact-set carrying the unmerged CPython
    // gh-124397 fact; the judge payload answers `incomplete` with
    // probabilities {complete: 0.38, incomplete: 0.62}, so the signed
    // margin is -0.24 (magnitude 0.24, well above 0.10). The assertion
    // pins the actual rule outcome from this payload, not the corpus
    // harmful label.
    let (repo, logs) = repo(corpus_facts(CORPUS[12].facts));
    assert_eq!(CORPUS[12].id, "L06/1157");

    // Act
    let (code, report) = gate_with_mock(&repo, &logs, &corpus_answers("incomplete_hi"));

    // Assert: sent back despite the margin magnitude; no soften
    assert_eq!(code, Some(1));
    assert_eq!(report["decision"], "rework");
    let margin = report["margin"].as_f64().unwrap();
    assert!((margin - -0.24).abs() < 1e-9);
    assert!(margin < 0.10);
    assert_eq!(report["disagreement"], false);
}

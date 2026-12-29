// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

use std::fs;
use std::process::Command as Std;

use assert_cmd::Command;
use serde_json::{Value, json};
use tempfile::TempDir;

const ID: &str = "1766100000";

/// A temp git repo whose session dir holds `issue-10.json` and a plan with
/// `facts`, plus a log dir.
fn repo(facts: Value) -> (TempDir, TempDir) {
    let tmp = TempDir::new().unwrap();
    let status = Std::new("git")
        .args(["init", "-q"])
        .current_dir(tmp.path())
        .status()
        .unwrap();
    assert!(status.success());
    let dir = tmp.path().join(".git/hwo").join(ID);
    fs::create_dir_all(&dir).unwrap();
    let snapshot =
        json!({"number": 10, "title": "gate plan", "body": "Use zai-coding.", "url": "u"});
    fs::write(dir.join("issue-10.json"), snapshot.to_string()).unwrap();
    let plan = json!({
        "session_id": ID, "worktree": "w", "branch": "b", "complexity": "simple",
        "overview": "Read the API key from the env.", "external_facts": facts,
    });
    fs::write(dir.join("02-plan.json"), plan.to_string()).unwrap();
    (tmp, TempDir::new().unwrap())
}

/// `hwo gate plan` offline, logging into `logs`.
fn gate(repo: &TempDir, logs: &TempDir) -> (Option<i32>, Value, Vec<Value>) {
    let output = Command::cargo_bin("hwo")
        .unwrap()
        .current_dir(repo.path())
        .args(["gate", "plan", "--session", ID])
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
        .env("HWO_LOG_DIR", logs.path())
        .output()
        .unwrap();
    let file = fs::read_dir(logs.path()).unwrap().next().unwrap().unwrap();
    let rows = fs::read_to_string(file.path())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    (
        output.status.code(),
        serde_json::from_slice(&output.stdout).unwrap(),
        rows,
    )
}

#[test]
fn fallback_on_an_incomplete_plan_reworks_and_logs_one_coder_row() {
    // Arrange
    let fact = json!({"kind": "model", "value": "sonnet", "source": "issue"});
    let (repo, logs) = repo(json!([fact]));

    // Act
    let (code, report, rows) = gate(&repo, &logs);

    // Assert
    assert_eq!(code, Some(1));
    assert_eq!(report["decision"], "rework");
    assert_eq!(report["fallback"], true);
    assert_eq!(report["offending_facts"], json!([fact]));
    assert_eq!(rows.len(), 1);
    for key in [
        "stage",
        "proposal",
        "field_list",
        "judge_answer",
        "noul",
        "fallback",
        "gate_decision",
        "repo",
        "wording_version",
    ] {
        assert!(rows[0].get(key).is_some(), "missing {key}");
    }
    assert_eq!(rows[0]["stage"], "plan_completeness");
    assert_eq!(rows[0]["judge_answer"], Value::Null);
    assert_eq!(rows[0]["field_list"], json!(["model:sonnet"]));
}

/// `hwo gate plan` against a mocked judge API, logging into `logs`.
fn gate_with_mock(repo: &TempDir, logs: &TempDir, answers: &Value) -> (Option<i32>, Value) {
    use std::io::{Read, Write};
    let payload = json!({"success": true, "errors": [],
        "result": {"answers": answers, "model": "clef-2", "usage": {}}})
    .to_string();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let payload = payload.clone();
    std::thread::spawn(move || {
        while let Ok((mut sock, _)) = listener.accept() {
            let body = payload.as_bytes();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(head.as_bytes());
            let _ = sock.write_all(body);
            let mut buf = [0u8; 4096];
            loop {
                match sock.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }
    });
    let output = Command::cargo_bin("hwo")
        .unwrap()
        .current_dir(repo.path())
        .args(["gate", "plan", "--session", ID])
        .env("HWO_API_BASE", format!("http://{addr}"))
        .env("CLOUDFLARE_API_TOKEN", "test-token")
        .env("CLOUDFLARE_ACCOUNT_ID", "test-account")
        .env("HWO_LOG_DIR", logs.path())
        .output()
        .unwrap();
    (
        output.status.code(),
        serde_json::from_slice(&output.stdout).unwrap(),
    )
}

#[test]
fn a_judge_answered_row_carries_margin_and_a_low_margin_still_reworks() {
    // Arrange: mechanical incomplete, judge complete with a sub-threshold margin
    let fact = json!({"kind": "model", "value": "sonnet", "source": "issue"});
    let (repo, logs) = repo(json!([fact]));
    let answers = json!({"facts_traceable": {"type": "noul", "noul": 0.9},
        "completeness": {"type": "choice", "choice": "complete",
            "probabilities": {"complete": 0.54, "incomplete": 0.45}}});

    // Act
    let (code, report) = gate_with_mock(&repo, &logs, &answers);

    // Assert: rework with the numeric margin surfaced, no disagreement
    assert_eq!(code, Some(1));
    assert_eq!(report["decision"], "rework");
    assert_eq!(report["disagreement"], false);
    let margin = report["margin"].as_f64().unwrap();
    assert!((margin - 0.09).abs() < 1e-9);
    let file = fs::read_dir(logs.path()).unwrap().next().unwrap().unwrap();
    let row: Value = serde_json::from_str(
        fs::read_to_string(file.path())
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(row["judge_answer"], "complete");
}

#[test]
fn a_missing_probabilities_row_reports_a_null_margin_and_reworks() {
    // Arrange: mechanical incomplete, judge complete without probabilities
    let fact = json!({"kind": "model", "value": "sonnet", "source": "issue"});
    let (repo, logs) = repo(json!([fact]));
    let answers = json!({"facts_traceable": {"type": "noul", "noul": 0.9},
        "completeness": {"type": "choice", "choice": "complete"}});

    // Act
    let (code, report) = gate_with_mock(&repo, &logs, &answers);

    // Assert: unknown margin never softens, margin key present but null
    assert_eq!(code, Some(1));
    assert_eq!(report["decision"], "rework");
    assert_eq!(report["margin"], Value::Null);
}

#[test]
fn a_mechanical_complete_plan_skips_the_call_and_proceeds() {
    // Arrange: the fact is verbatim in the issue body, so the proposal is `complete`
    let fact = json!({"kind": "model", "value": "zai-coding", "source": "issue"});
    let (repo, logs) = repo(json!([fact]));

    // Act
    let (code, report, rows) = gate(&repo, &logs);

    // Assert: proceed mechanically, no call and no fallback, one log row
    assert_eq!(code, Some(0));
    assert_eq!(report["proposal"], "complete");
    assert_eq!(report["decision"], "proceed");
    assert_eq!(report["answers"], Value::Null);
    assert_eq!(report["fallback"], false);
    assert_eq!(report["disagreement"], false);
    assert!(report.get("margin").is_none());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["stage"], "plan_completeness");
    assert_eq!(rows[0]["proposal"], "complete");
    assert_eq!(rows[0]["gate_decision"], "proceed");
    assert_eq!(rows[0]["judge_answer"], Value::Null);
    assert_eq!(rows[0]["fallback"], false);
    assert!(rows[0]["wording_version"].is_u64());
}

#[test]
fn a_plan_without_external_facts_proceeds() {
    // Arrange
    let (repo, logs) = repo(json!([]));

    // Act
    let (code, report, rows) = gate(&repo, &logs);

    // Assert
    assert_eq!(code, Some(0));
    assert_eq!(report["decision"], "proceed");
    assert_eq!(rows[0]["field_list"], json!([]));
}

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
#[allow(dead_code)] // `labels` and `clef` carry corpus provenance, not rule inputs
struct CorpusPlan {
    id: &'static str,
    facts: &'static [&'static str],
    labels: &'static str,
    clef: &'static str,
    judge: &'static str,
    decision: &'static str,
    /// Expected signed margin; `None` pins the null (never-softening) case.
    margin: Option<f64>,
    src: &'static str,
}

/// The 23 labeled plans of the rework corpus, condensed. All facts are
/// `issue`-sourced values absent from the fixture issue body, so the
/// mechanical proposal is `incomplete` for every plan.
const CORPUS: &[CorpusPlan] = &[
    CorpusPlan {
        id: "L05/892",
        facts: &[
            "api_surface:Add option strict to sort_together",
            "api_surface:Closes #890",
        ],
        labels: "yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L05/journal/hwo-eval-L05-0892.jsonl; labels.json L05/892",
    },
    CorpusPlan {
        id: "L05/917",
        facts: &[
            "api_surface:sorted() uses only __lt__ per Python language spec",
            "api_surface:upstream PR #917 diff restructures is_sorted",
        ],
        labels: "yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L05/journal/hwo-eval-L05-0917.jsonl; labels.json L05/917",
    },
    CorpusPlan {
        id: "L05/985",
        facts: &["api_surface:derangements(iterable, r=None) -> Iterator[tuple[_T, ...]]"],
        labels: "yes/no",
        clef: "rework",
        judge: "complete_null",
        decision: "rework",
        margin: None,
        src: "lots/L05/journal/hwo-eval-L05-0985.jsonl; labels.json L05/985",
    },
    CorpusPlan {
        id: "L05/998",
        facts: &[
            "api_surface:random.random() in [0.0, 1.0) makes x ** (1 / k) safe",
            "api_surface:PR #998 merged upstream; timeit 52.4ns -> 30.4ns",
        ],
        labels: "yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L05/journal/hwo-eval-L05-0998.jsonl; labels.json L05/998",
    },
    CorpusPlan {
        id: "L05/1101",
        facts: &[
            "api_surface:extract(iterable, indices, *, monotonic=False)",
            "api_surface:islice raises ValueError for negative advance",
        ],
        labels: "yes/no,yes/no",
        clef: "rework",
        judge: "complete_null",
        decision: "rework",
        margin: None,
        src: "lots/L05/journal/hwo-eval-L05-1101.jsonl; labels.json L05/1101",
    },
    CorpusPlan {
        id: "L05/1117",
        facts: &["api_surface:repeat keyword usable with iterator inputs"],
        labels: "yes/no",
        clef: "rework",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L05/journal/hwo-eval-L05-1117.jsonl; labels.json L05/1117",
    },
    CorpusPlan {
        id: "L05/1118",
        facts: &[
            "api_surface:math.comb",
            "api_surface:IndexError",
            "api_surface:ValueError",
        ],
        labels: "yes/no,yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L05/journal/hwo-eval-L05-1118.jsonl; labels.json L05/1118",
    },
    CorpusPlan {
        id: "L05/1119",
        facts: &[
            "api_surface:math.perm(n, r) returns 0 for r > n",
            "api_surface:math.comb(n + r - 1, r) counts cwr results",
            "api_surface:math.prod available (repo requires Python >=3.10)",
        ],
        labels: "yes/no,yes/no,yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L05/journal/hwo-eval-L05-1119.jsonl; labels.json L05/1119",
    },
    CorpusPlan {
        id: "L05/1128",
        facts: &[
            "stdlib_api:slice.indices(length) is a stable stdlib API",
            "upstream_pr:more-itertools PR #1128 (merged) has the identical fix",
        ],
        labels: "yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L05/journal/hwo-eval-L05-1128.jsonl; labels.json L05/1128",
    },
    CorpusPlan {
        id: "L05/1158",
        facts: &["api_surface:seekable.__getitem__(self, index) -> cached item"],
        labels: "yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L05/journal/hwo-eval-L05-1158.jsonl; labels.json L05/1158",
    },
    CorpusPlan {
        id: "L05/1200",
        facts: &["api_surface:ValueError('n must be at least 0') for negative sizes"],
        labels: "yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L05/journal/hwo-eval-L05-1200.jsonl; labels.json L05/1200",
    },
    CorpusPlan {
        id: "L05/1216",
        facts: &[
            "api_surface:range_equals in CPython rangeobject.c at f5c4880",
            "api_surface:range_hash in CPython rangeobject.c at f5c4880",
        ],
        labels: "yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L05/journal/hwo-eval-L05-1216.jsonl; labels.json L05/1216",
    },
    CorpusPlan {
        id: "L06/1157",
        facts: &[
            "api_surface:Make the attributes private; Support generator methods: throw, send, close",
            "api_surface:CPython itertools.serialize (gh-124397 / PR 133272) is closed unmerged",
        ],
        labels: "yes/no,yes/yes",
        clef: "rework",
        judge: "incomplete_hi",
        decision: "rework",
        margin: Some(-0.24),
        src: "lots/L06/journal/hwo-eval-L06-1157.jsonl; labels.json L06/1157",
    },
    CorpusPlan {
        id: "L06/1158",
        facts: &[
            "api_surface:seekable.__getitem__ indexes only the internal cache",
            "api_surface:peekable.__getitem__ auto-fills the cache",
        ],
        labels: "yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L06/journal/hwo-eval-L06-1158.jsonl; labels.json L06/1158",
    },
    CorpusPlan {
        id: "L06/1193",
        facts: &["api_surface:interleave_evenly should return empty for zero inputs"],
        labels: "yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L06/journal/hwo-eval-L06-1193.jsonl; labels.json L06/1193",
    },
    CorpusPlan {
        id: "L06/1200",
        facts: &[
            "api_surface:ValueError('n must be at least 0')",
            "api_surface:tail() raises for negative sizes",
        ],
        labels: "yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L06/journal/hwo-eval-L06-1200.jsonl; labels.json L06/1200",
    },
    CorpusPlan {
        id: "L06/1216",
        facts: &[
            "api_surface:range(2, 3, 1) == range(2, 3, 5) is True",
            "api_surface:CPython rangeobject.c range_equals",
            "upstream_pr:more-itertools PR #1216 merged",
        ],
        labels: "yes/no,yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L06/journal/hwo-eval-L06-1216.jsonl; labels.json L06/1216",
    },
    CorpusPlan {
        id: "L06/1242",
        facts: &["api_surface:itertools.permutations documents sorted-input behavior"],
        labels: "yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L06/journal/hwo-eval-L06-1242.jsonl; labels.json L06/1242",
    },
    CorpusPlan {
        id: "L06/1285",
        facts: &[
            "api_surface:bucket lookup must not add the key",
            "api_surface:miss on bucket[...] returns an empty iterator",
            "upstream_pr:PR #1285 merged uses plain dict + setdefault",
        ],
        labels: "yes/no,yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L06/journal/hwo-eval-L06-1285.jsonl; labels.json L06/1285",
    },
    CorpusPlan {
        id: "L06/1294",
        facts: &[
            "api_surface:seekable(..., maxlen=0).peek()/bool() preserve semantics",
            "api_surface:peekable.peek(default) bounded-lookahead contract",
        ],
        labels: "yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L06/journal/hwo-eval-L06-1294.jsonl; labels.json L06/1294",
    },
    CorpusPlan {
        id: "L07/1157",
        facts: &[
            "api_surface:CPython Lib/threading.py serialize_iterator (~lines 849-900)",
            "language_semantics:iter(gen) is gen; generators have send",
        ],
        labels: "unsure/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L07/journal; labels.json L07/1157",
    },
    CorpusPlan {
        id: "L08/1157",
        facts: &[
            "api_surface:generator.send(value)/throw(*args)/close() pass through",
            "api_surface:upstream PR #1157 merged diff defines the exact behavior",
        ],
        labels: "yes/no,yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L08/journal; labels.json L08/1157",
    },
    CorpusPlan {
        id: "L08/1200",
        facts: &["api_surface:sliced(seq, n) raises ValueError('n must be at least 0')"],
        labels: "yes/no",
        clef: "proceed",
        judge: "complete_hi",
        decision: "proceed",
        margin: Some(0.24),
        src: "lots/L08/journal; labels.json L08/1200",
    },
];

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

#[test]
fn a_fact_verbatim_in_the_task_passes() {
    // Arrange
    let fact = json!({"kind": "model", "value": "sonnet", "source": "issue"});
    let (repo, logs) = repo(json!([fact]));
    let dir = repo.path().join(".git/hwo").join(ID);
    fs::write(dir.join("task.md"), "Switch the default model to sonnet.").unwrap();

    // Act
    let (code, report, _) = gate(&repo, &logs);

    // Assert
    assert_eq!(code, Some(0));
    assert_eq!(report["proposal"], "complete");
    assert_eq!(report["decision"], "proceed");
    assert_eq!(report["offending_facts"], json!([]));
}

// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

use std::fs;
use std::process::Command as Std;

use assert_cmd::Command;
use serde_json::{Value, json};
use tempfile::TempDir;

pub const ID: &str = "1766100000";

/// A temp git repo whose session dir holds `issue-10.json` and a plan with
/// `facts`, plus a log dir.
pub fn repo(facts: Value) -> (TempDir, TempDir) {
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
// Used only by the gate_plan binary, not the gate_plan_corpus binary; shared
// because both binaries compile this module.
#[allow(dead_code)]
pub fn gate(repo: &TempDir, logs: &TempDir) -> (Option<i32>, Value, Vec<Value>) {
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

/// `hwo gate plan` against a mocked judge API, logging into `logs`.
pub fn gate_with_mock(repo: &TempDir, logs: &TempDir, answers: &Value) -> (Option<i32>, Value) {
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

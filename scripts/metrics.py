#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs
"""Print judge-call metrics as one JSON object of counts (no PII).

Usage: python3 -I scripts/metrics.py baseline | hwo [--exclude-repo OWNER/NAME]
Method: docs/metrics/README.md
"""

import argparse
import collections
import glob
import json
import os
import re
import time

NAMES = {"decisions-judge_judge", "mcp__decisions-judge__judge"}
SOURCES = (("pi", ".pi/agent/sessions"), ("claude", ".claude/projects"))
# Pre-hwo gate templates as sorted key sets, digits normalized to N.
GATES = {tuple(g.split()) for g in ("tier", "tier_N", "premise_consistent verdict")}
GATES |= {("completeness", "facts_traceable"), ("plan_complete",)}
GATES |= {("plan_complete", "undeclared_facts")}
CAUSES = {  # fallback error text -> fixed enum; first match wins
    "shape": "question|criteria|images? map|must be|schema|validation"
    "|not supported with images",
    "model_or_network": "timed out|timeout|max_tokens|http 5|429|typesafe|invalid image",
    "config": "credential|token|unauthori|unknown model|provider model",
}
OUTCOMES = ("calls", "ok", "malformed", "fallback", "no_result", "failed")
Counter, tally = collections.Counter, collections.defaultdict


def rows(paths, keep):
    """Yield the JSON objects of lines whose raw bytes pass keep."""
    for path in paths:
        with open(path, "rb") as fh:
            for line in filter(keep, fh):
                try:
                    row = json.loads(line)
                except ValueError:
                    continue
                if isinstance(row, dict):
                    yield row


def model_id(m):
    return re.sub(r"[^\w.:-]", "_", str(m).rsplit("/", 1)[-1]) if m else "unknown"


def enum(v):
    return v if isinstance(v, str) and re.fullmatch("[a-z_]+", v) else "other"


def scan(src, path, calls, results):
    """One pass over a transcript: record judge call args and results by call id."""
    pending = set()  # claude call ids in this file: their results omit the tool name
    seen = lambda b: b"tool_use_id" in b and any(p in b for p in pending)
    keep = lambda b: b"decisions-judge" in b or seen(b)
    for row in rows([path], keep):
        msg = row.get("message")
        if not isinstance(msg, dict):
            continue
        ts, content = str(row.get("timestamp")), msg.get("content")
        mo = ts[:7] if re.match(r"\d{4}-\d{2}", ts) else ""
        if msg.get("role") == "toolResult" and msg.get("toolName") in NAMES:
            results[msg.get("toolCallId")] = content
        for c in content if isinstance(content, list) else []:
            if not isinstance(c, dict):
                continue
            if c.get("type") == "tool_result" and c.get("tool_use_id") in calls:
                results[c["tool_use_id"]] = c.get("content")
            elif c.get("type") in ("toolCall", "tool_use") and c.get("name") in NAMES:
                cid = c.get("id")
                if cid not in calls or (mo and not calls[cid][1]):  # first dated
                    calls[cid] = (src, mo, c.get("arguments") or c.get("input"))
                if src == "claude" and isinstance(cid, str):
                    pending.add(cid.encode())


def outcome(r):
    """Classify from the judge envelope, the first JSON object in the result."""
    if r is None:
        return "no_result", None
    if isinstance(r, list):
        r = "\n".join(str(x.get("text", "")) for x in r if isinstance(x, dict))
    t = r if isinstance(r, str) else json.dumps(r)
    try:
        env = json.JSONDecoder().raw_decode(t, t.index("{"))[0]
    except ValueError:
        env = None
    env = env if isinstance(env, dict) else None
    if env and env.get("fallback") is True:
        return "fallback", env
    return ("ok" if env and "answers" in env else "malformed"), env


def kind(args):
    q = args.get("questions") if isinstance(args, dict) else None
    if not isinstance(q, dict):
        return "unparsed"
    keys = tuple(sorted({re.sub(r"\d+", "N", k) for k in q}))
    return "gate" if keys in GATES else "adhoc"


def cause(error):
    e = str(error).lower()
    return next((name for name, rx in CAUSES.items() if re.search(rx, e)), "other")


def baseline(home):
    calls, results = {}, {}
    for src, sub in SOURCES:
        for path in glob.glob(f"{home}/{sub}/**/*.jsonl", recursive=True):
            scan(src, path, calls, results)
    blank = lambda: dict.fromkeys(OUTCOMES, 0)
    totals, by_kind = blank(), tally(lambda: {**blank(), "with_images": 0})
    by_month, by_source = tally(blank), tally(blank)
    causes, models = tally(Counter), Counter()
    for cid, (src, mo, args) in calls.items():
        k, (out, env) = kind(args), outcome(results.get(cid))
        for b in (totals, by_kind[k], by_month[mo or "undated"], by_source[src]):
            b["calls"] += 1
            b[out] += 1
            b["failed"] += out in ("malformed", "fallback")
        by_kind[k]["with_images"] += bool(isinstance(args, dict) and args.get("images"))
        if out == "fallback":
            causes[k][cause(env.get("error"))] += 1
        if env:
            models[model_id(env.get("model"))] += 1
    dated, n = sorted(m for m in by_month if m != "undated"), max(totals["calls"], 1)
    return {
        "months": dated[:1] + dated[-1:],
        "totals": totals,
        "share": {k: round(100 * totals[k] / n, 1) for k in OUTCOMES[2:]},
        "by_kind": by_kind,
        "by_month": by_month,
        "by_source": by_source,
        "fallback_cause_by_kind": causes,
        "by_model": models,
    }


def log_dir():
    d, x = os.environ.get("HWO_LOG_DIR", ""), os.environ.get("XDG_STATE_HOME", "")
    x = x if os.path.isabs(x) else os.path.expanduser("~/.local/state")
    return d if os.path.isabs(d) else os.path.join(x, "hwo")  # relative ignored


def hwo(directory, exclude):
    """hwo-written rows (ts and repo set), minus excluded repos."""
    months, models = set(), Counter()
    by_stage, decisions = tally(Counter), tally(Counter)
    handoff = Counter(checks=0, ok=0)
    judge = Counter(calls=0, rejected=0, normalized=0, fallback=0)
    paths = sorted(glob.glob(os.path.join(directory, "*.jsonl")))
    for r in rows(paths, lambda b: b'"ts"' in b and b'"repo"' in b):
        ts, repo = r.get("ts"), r.get("repo")
        if not isinstance(ts, (int, float)) or not repo or repo in exclude:
            continue
        months.add(time.strftime("%Y-%m", time.gmtime(ts)))
        stage, fallback = enum(r.get("stage")), int(r.get("fallback") is True)
        by_stage[stage].update(rows=1, fallback=fallback)
        if "gate_decision" in r:
            decisions[stage][enum(r["gate_decision"])] += 1
        if stage == "handoff":
            handoff.update(checks=1, ok=r.get("ok") is True)
        if stage == "judge":
            judge.update(calls=1, fallback=fallback, rejected=bool(r.get("rejected")))
            judge.update(normalized=bool(r.get("normalized")))
        if r.get("model"):
            models[model_id(r["model"])] += 1
    return {
        "months": sorted(months)[:1] + sorted(months)[-1:],
        "rows": sum(s["rows"] for s in by_stage.values()),
        "excluded_repos_count": len(exclude),
        "by_stage": by_stage,
        "gate_decisions": decisions,
        "handoff": handoff,
        "judge": judge,
    } | ({"by_model": models} if models else {})


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="mode", required=True)
    sub.add_parser("baseline", help="pre-hwo decisions-judge calls in transcripts")
    h = sub.add_parser("hwo", help="the hwo decision log")
    h.add_argument("--exclude-repo", action="append", default=[], metavar="OWNER/NAME")
    a = ap.parse_args()
    home, logs = os.path.expanduser("~"), log_dir()
    out = baseline(home) if a.mode == "baseline" else hwo(logs, set(a.exclude_repo))
    out |= {"generated": time.strftime("%Y-%m-%d"), "mode": a.mode}
    print(json.dumps(out, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()

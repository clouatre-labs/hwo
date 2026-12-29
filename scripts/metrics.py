#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs
"""Print judge-call metrics as one JSON object of counts (no PII).

Usage: python3 -I scripts/metrics.py hwo [--exclude-repo OWNER/NAME]
Method: docs/metrics/README.md
"""

import argparse
import collections
import glob
import json
import os
import re
import time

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
    h = sub.add_parser("hwo", help="the hwo decision log")
    h.add_argument("--exclude-repo", action="append", default=[], metavar="OWNER/NAME")
    a = ap.parse_args()
    out = hwo(log_dir(), set(a.exclude_repo))
    out |= {"generated": time.strftime("%Y-%m-%d"), "mode": a.mode}
    print(json.dumps(out, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()

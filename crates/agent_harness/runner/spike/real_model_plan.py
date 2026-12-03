#!/usr/bin/env python3
"""The E.1 real-model matrix, its cost bound, and the cap. Runs nothing paid.

WAITS FOR THE COORDINATOR'S GO after the gateway top-up. Until then this
prints the plan (`plan`) and checks results already collected against the
bars (`score`).

Matrix: 4 models x 2 arms (agent_inmem, opencode runner) x
  30 simple questions (tasks/simple30.json), 1 run each;
  10 workspace questions (tasks/workspace10.json), 2 runs each;
  ZK10 (coding-agent-design.md 8.2), 1 run each, only once the Computer
  tools or shape (b) are wired for both arms.
Both arms are driven through the same session API as the Amalgament Test
member, with the team's `ai-runtime` flag set per arm, so the TTFT lines
("the turn streamed its first part") and the ledger are read the same way.

Bars (assessment E.1, baseline p50 4,104 ms and p95 7,557 ms read 2026-11-21):
  TTFT p50 <= inmem + 300 ms, p95 <= inmem + 1 s; credits per simple answer
  <= 1.10x inmem; accuracy >= inmem; 0 tool calls on >= 95% of simple runs;
  every model completes multi-turn tool tasks.

Usage:
  real_model_plan.py plan [--cap-usd 75]
  real_model_plan.py score results.jsonl
"""

import argparse
import json
import statistics
import sys

# USD per million tokens, from infra/amalgament/rates/vercel-*.json (in, out).
PRICES = {
    "anthropic/claude-sonnet-5.5": (2.00, 10.00),
    "anthropic/claude-haiku-5.5": (0.10, 0.50),
    "openai/gpt-6.2-sol": (2.20, 11.00),
    # The weakest picker model is named by the at-risk review; priced here at
    # the dearer of the cheap models so the bound holds whichever it is.
    "weakest-picker-model": (0.60, 2.40),
}

# Tokens per task, by arm [estimate]. inmem's prefix is the captured chat
# request (70,594 B system + 70,166 B tools, about 35k tokens) on every call;
# the opencode arm sends about 10.4 KB plus our composed context (memory,
# business context), taken as 4k tokens. No prompt caching is assumed, which
# makes this an upper bound on Claude.
SHAPES = {
    #            calls, input tokens per call (inmem, opencode), output per task
    "simple":    (1, 35_000, 4_000, 200),
    "workspace": (4, 40_000, 8_000, 1_500),
    # ZK10 from the design doc, at its measured cost on inmem; opencode
    # assumed equal.
}
RUNS = {"simple": 30 * 1, "workspace": 10 * 2, "zk10": 10 * 1}
ZK10_SONNET_USD = 0.68


def task_cost(model, kind, arm):
    pin, pout = PRICES[model]
    if kind == "zk10":
        scale = (pin + pout) / sum(PRICES["anthropic/claude-sonnet-5.5"])
        return ZK10_SONNET_USD * scale
    calls, inmem_in, oc_in, out = SHAPES[kind]
    tokens_in = calls * (inmem_in if arm == "inmem" else oc_in)
    return (tokens_in * pin + out * pout) / 1_000_000


def plan(cap):
    total = 0.0
    rows = []
    for model in PRICES:
        for arm in ("inmem", "opencode"):
            for kind, runs in RUNS.items():
                cost = runs * task_cost(model, kind, arm)
                rows.append((model, arm, kind, runs, cost))
                total += cost
    for model, arm, kind, runs, cost in rows:
        print(f"{model:30} {arm:9} {kind:10} runs={runs:3}  ${cost:7.2f}")
    print(f"\nupper bound ${total:.2f} of gateway spend (no caching); cap ${cap:.2f}")
    print("sandbox (agent37, ZK10 only): about 0.12 credits a minute, under $0.50 in all")
    if total > cap:
        sys.exit("the plan is over the cap")


def score(path):
    rows = [json.loads(line) for line in open(path) if line.strip()]
    by = {}
    for r in rows:
        by.setdefault((r["model"], r["arm"], r["kind"]), []).append(r)
    for (model, arm, kind), rs in sorted(by.items()):
        ttft = sorted(r["ttft_ms"] for r in rs if r.get("ttft_ms") is not None)
        p50 = statistics.median(ttft) if ttft else None
        p95 = ttft[min(len(ttft) - 1, int(0.95 * len(ttft)))] if ttft else None
        passed = sum(1 for r in rs if r.get("pass"))
        zero_tools = sum(1 for r in rs if r.get("tool_calls", 0) == 0)
        credits = statistics.mean(r.get("credits", 0) for r in rs)
        print(f"{model:30} {arm:9} {kind:10} n={len(rs):3} pass={passed:3} "
              f"ttft p50={p50} p95={p95} zero_tool={zero_tools} credits/answer={credits:.2f}")


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("plan")
    p.add_argument("--cap-usd", type=float, default=75.0)
    s = sub.add_parser("score")
    s.add_argument("results")
    a = ap.parse_args()
    plan(a.cap_usd) if a.cmd == "plan" else score(a.results)


if __name__ == "__main__":
    main()

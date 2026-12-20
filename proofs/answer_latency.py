#!/usr/bin/env python3
"""answer_latency.py ORIGIN TOKEN_FILE N : N synthetic memory_answer calls against a host; prints each round trip, store and model ms."""
import sys, time, json, re
import httpx2 as httpx
origin, tok, n = sys.argv[1].rstrip("/"), open(sys.argv[2]).read().strip(), int(sys.argv[3])
h = {"authorization": "Bearer " + tok, "accept": "application/json, text/event-stream"}
c = httpx.Client(headers=h, timeout=60)
def call(name, **a):
    t = time.perf_counter()
    r = c.post(origin + "/mcp", json={"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": a}})
    ms = (time.perf_counter() - t) * 1000
    st = re.search(r"store;dur=([\d.]+), model;dur=([\d.]+)", r.headers.get("server-timing", ""))
    return r.json()["result"], ms, (float(st[1]), float(st[2])) if st else (0, 0)
facts = ["The club trip budget is 4500 rupees per member.", "The review meeting is on Tuesday at 4pm.", "The garden plants need water every Sunday.", "Server backup runs at midnight and is kept for 30 days."]
for f in facts: call("memory_remember", text="Synthetic: " + f)
qs = ["What is the club trip budget?", "When is the review meeting?", "How often are the plants watered?", "When does the backup run?", "How long are backups kept?"]
rows = []
for i in range(n):
    r, ms, (st, mo) = call("memory_answer", question=qs[i % len(qs)])
    sc = r.get("structuredContent", {})
    rows.append((ms, st, mo, sc.get("recorded")))
    print(f"{i:2d} {ms:7.0f} ms total, store {st:5.0f}, model {mo:6.0f}, recorded {sc.get('recorded')}")
ts = sorted(r[0] for r in rows)
print(f"{n} answers: p50 {ts[n//2]:.0f} ms, p95 {ts[int(n*.95)] if int(n*.95)<n else ts[-1]:.0f} ms, max {ts[-1]:.0f}, recorded {sum(1 for r in rows if r[3])}")

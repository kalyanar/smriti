#!/usr/bin/env python3
"""answer_bench.py ORIGIN TOKEN_FILE : synthetic multi-note questions against memory_answer; prints per question the answer and whether
every expected item appears. Notes are long enough that a 700-character clip or a 6-note list loses part of the answer. Synthetic data only."""
import sys, json
import httpx2 as httpx
origin, tok = sys.argv[1].rstrip("/"), open(sys.argv[2]).read().strip()
c = httpx.Client(headers={"authorization": "Bearer " + tok, "accept": "application/json, text/event-stream"}, timeout=600)
n = 0
def call(name, **a):
    global n; n += 1
    r = c.post(origin + "/mcp", json={"jsonrpc": "2.0", "id": n, "method": "tools/call", "params": {"name": name, "arguments": a}}).json()["result"]
    return r.get("structuredContent") if r.get("structuredContent") is not None else {"text": r["content"][0]["text"]}
pad = " The crew logged the usual shift paperwork and the weather that day." * 12  # about 800 characters of filler
def put(text, at): call("memory_remember", text=text, at=at)
# 1: a list spread over many notes (one process each, the key fact after the filler)
procs = ["alkylation", "hydrocracking", "coking", "reforming", "isomerization", "desulfurization", "visbreaking", "fractionation"]
for i, p in enumerate(procs): put(f"Refinery visit {i + 1} at Lake Charles. {pad} The unit I toured that day ran {p}.", f"2025-02-{i + 1:02d}")
# 2: a fact whose answer depends on dates
put(f"Trip planning. {pad} I booked the flight to Lisbon for the 14th of May.", "2025-03-01")
put(f"Trip planning again. {pad} The Lisbon flight moved to the 21st of May.", "2025-04-10")
# 3: an answer after the filler in a single long note
put(f"Long chat about gardens. {pad} In the end I chose the Meyer lemon tree for the south corner.", "2025-05-05")
qs = [("Which refinery processes did I see at Lake Charles?", procs), ("When is my Lisbon flight?", ["21"]), ("Which tree did I choose for the south corner?", ["meyer"])]
ok = 0
for q, want in qs:
    r = call("memory_answer", question=q)
    a = (r.get("answer") or "").lower()
    hit = [w for w in want if w in a]
    good = len(hit) == len(want)
    ok += good
    print(f"{'PASS' if good else 'FAIL'} {len(hit)}/{len(want)} cites={len(r.get('cites', []))} :: {q} -> {(r.get('answer') or r.get('reason'))!s:.160}")
print(f"{ok}/{len(qs)} questions fully answered")

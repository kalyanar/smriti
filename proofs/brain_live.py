#!/usr/bin/env python3
"""brain_live.py ORIGIN TOKEN_FILE [N] : the brain with a real chat model, synthetic notes only (one with a Tamil-script name, one
with the same name transliterated). Remembers, waits for the cycle to drain, prints facts, people, pages, then N answers with
latency (p50/p95). Shapes and counts are the result, not the model's wording. Leaves the store as it is: erase it after."""
import sys, time, json, re
import httpx2 as httpx
origin, tok = sys.argv[1].rstrip("/"), open(sys.argv[2]).read().strip()
N = int(sys.argv[3]) if len(sys.argv) > 3 else 20
c = httpx.Client(headers={"authorization": "Bearer " + tok, "accept": "application/json, text/event-stream"}, timeout=120)
def call(name, **a):
    t = time.perf_counter()
    r = c.post(origin + "/mcp", json={"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": a}})
    ms = (time.perf_counter() - t) * 1000
    res = r.json()["result"]
    return res.get("structuredContent") or {}, res.get("isError"), ms
notes = ["Synthetic: Lunch with அசோக் at the market. அசோக் likes mangoes.",
 "Synthetic: Then Ashok called about the cricket tickets. Ashok will pay on Friday.",
 "Synthetic: Meera plays the violin on Thursday evenings. Meera practises daily.",
 "Synthetic: The club trip budget is 4500 rupees per member.",
 "Synthetic: Asha said the plumber will come on Monday.",
 "Synthetic: Meera moved her violin lesson to Saturday morning."]
for n in notes: call("memory_remember", text=n)
print("remembered", len(notes))
t0 = time.time(); last, still = -1, 0
while time.time() - t0 < 240:
    f, _, _ = call("memory_facts")
    still = still + 1 if f.get("count", 0) == last and time.time() - t0 > 45 else 0
    last = f.get("count", 0)
    if still >= 8: break
    time.sleep(3)
print(f"cycle settled after {time.time()-t0:.0f} s with {last} facts")
f, err, _ = call("memory_facts"); print("facts:", f["count"], "contradictions:", len(f["contradictions"]), "error:", err)
for x in f["facts"][:8]: print("  fact:", x["about"], "|", x["claim"][:70], "|", x["source"][:20])
p, _, _ = call("memory_people"); print("people:", [x["name"] for x in p["people"]])
g, _, _ = call("memory_pages"); print("pages:", [(x["slug"], x["kind"]) for x in g["pages"]])
qs = ["What does Meera play and when?", "When did Meera move her violin lesson?", "What is the club trip budget?", "What does Ashok do on Friday?", "When is the plumber coming?"]
ts, rec, page_cited = [], 0, 0
for i in range(N):
    r, err, ms = call("memory_answer", question=qs[i % len(qs)])
    ts.append(ms); rec += bool(r.get("recorded"))
    page_cited += any(x["key"].startswith("page:") for x in r.get("cites", []))
    if i < 5: print(f"  answer {i}: {ms:.0f} ms recorded={r.get('recorded')} cites={[x['key'][:14] for x in r.get('cites', [])]} {str(r.get('answer'))[:60]}")
ts.sort()
print(f"{N} answers: p50 {ts[N//2]:.0f} ms, p95 {ts[min(N-1,int(N*.95))]:.0f} ms, recorded {rec}, citing a page {page_cited}")

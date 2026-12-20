#!/usr/bin/env python3
"""ingest_bench.py ORIGIN TOKEN_FILE single|batched : stores one synthetic 50-session haystack (12 turns each, 600 notes) and times it.
single = one memory_remember per note (what an agent without batching does); batched = memory_remember notes[100]. Synthetic data only."""
import sys, time, random, httpx2 as httpx
origin, tok, mode = sys.argv[1].rstrip("/"), open(sys.argv[2]).read().strip(), sys.argv[3]
c = httpx.Client(headers={"authorization": "Bearer " + tok, "accept": "application/json, text/event-stream"}, timeout=300)
def call(name, **a):
    r = c.post(origin + "/mcp", json={"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": a}}).json()["result"]
    return r.get("structuredContent") if r.get("structuredContent") is not None else r["content"][0]["text"]
random.seed(11)
topics = ["garden", "violin", "cricket", "plumber", "dentist", "train", "market", "kitchen", "college", "budget", "bicycle", "holiday"]
notes = []
for s in range(50):
    for t in range(12):
        who = ["user", "assistant"][t % 2]
        words = " ".join(random.choice(topics) + random.choice([" plan", " idea", " problem", " question", " update"]) for _ in range(40))
        notes.append({"text": f"[session {s} turn {t}] {who}: {words}.", "at": f"2025-{1 + s % 12:02d}-{1 + t:02d}"})
t0 = time.time()
if mode == "single":
    for n in notes: call("memory_remember", text=n["text"], at=n["at"])
else:
    for i in range(0, len(notes), 100): r = call("memory_remember", notes=notes[i:i + 100])
dt = time.time() - t0
print(f"{mode}: {len(notes)} notes in {dt:.1f} s ({1000 * dt / len(notes):.0f} ms per note)")
t1 = time.time()
while True:  # vectors present once a meaning-only query finds notes by the vector leg
    s = call("memory_search", query="violin question update", limit=3)
    if s.get("vector") == "used" or time.time() - t1 > 600: break
    time.sleep(3)
print(f"first vector search ready {time.time() - t0:.1f} s after the start (vector={s.get('vector')})")

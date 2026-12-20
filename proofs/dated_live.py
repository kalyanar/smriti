#!/usr/bin/env python3
"""dated_live.py ORIGIN TOKEN_FILE : contradiction, resolve, a dated move and answers that prefer a person's page, on synthetic
notes imported as a chat (so each carries its own day). Waits on page text, not a clock. Synthetic data only."""
import sys, time, httpx2 as httpx
origin, tok = sys.argv[1].rstrip("/"), open(sys.argv[2]).read().strip()
c = httpx.Client(headers={"authorization": "Bearer " + tok, "accept": "application/json, text/event-stream"}, timeout=120)
def call(name, **a):
    t = time.perf_counter()
    r = c.post(origin + "/mcp", json={"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": a}}).json()["result"]
    return (r.get("structuredContent") if r.get("structuredContent") is not None else r["content"][0]["text"]), bool(r.get("isError")), (time.perf_counter() - t) * 1000
def page(slug):
    p, err, _ = call("memory_pages", slug=slug); return "" if err or not isinstance(p, dict) else p["text"]
def wait(slug, want, limit=420):
    t0 = time.time()
    while time.time() - t0 < limit:
        if want(page(slug)): return time.time() - t0
        time.sleep(6)
    return None
def clash():
    f, _, _ = call("memory_facts", limit=200); return f["contradictions"]
chat = "\n".join([
 "20/03/2026, 9:00 am - Joseph: Meera's violin lesson is on Thursday.",
 "21/03/2026, 9:00 am - Kavya: Meera's violin lesson is on Saturday.",
 "20/03/2026, 10:00 am - Joseph: Kabir's piano lesson is on Friday.",
 "22/03/2026, 10:00 am - Kavya: Kabir's piano lesson is moved to Sunday from 5 April 2026."])
r, err, ms = call("memory_import_chat", text=chat); print("import:", r, err, f"{ms:.0f} ms")
s = wait("profile-person-meera", lambda t: "violin" in t and "disagree" in t); print("contradiction on the page after", s and round(s), "s")
print("--- page meera:\n" + page("profile-person-meera"))
cl = clash(); print("contradictions:", cl)
a, _, ms = call("memory_answer", question="When is Meera's violin lesson?"); print(f"answer ({ms:.0f} ms):", a)
if cl:
    r, err, _ = call("memory_resolve", id=cl[0]["id"], side="b"); print("resolve b:", r, err)
    s = wait("profile-person-meera", lambda t: "disagree" not in t and "No longer current" in t); print("page followed after", s and round(s), "s")
    print("--- page meera after resolve:\n" + page("profile-person-meera"))
    a, _, ms = call("memory_answer", question="When is Meera's violin lesson?"); print(f"answer after ({ms:.0f} ms):", a)
s = wait("profile-person-kabir", lambda t: "piano" in t); print("kabir page after", s and round(s), "s")
print("--- page kabir (dated move):\n" + page("profile-person-kabir"))
print("contradictions now:", clash())

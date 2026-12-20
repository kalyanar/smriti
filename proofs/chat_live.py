#!/usr/bin/env python3
"""chat_live.py ORIGIN TOKEN_FILE : a synthetic WhatsApp export (about 200 messages, 3 senders, one with a Tamil name) imported twice;
shows people, facts and pages once the cycle settles, and that the second import adds nothing. Synthetic data only."""
import sys, time, random
import httpx2 as httpx
origin, tok = sys.argv[1].rstrip("/"), open(sys.argv[2]).read().strip()
c = httpx.Client(headers={"authorization": "Bearer " + tok, "accept": "application/json, text/event-stream"}, timeout=180)
def call(name, **a):
    t = time.perf_counter()
    r = c.post(origin + "/mcp", json={"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": a}})
    res = r.json()["result"]
    if res.get("isError"): print("ERROR TEXT:", res["content"][0]["text"][:300])
    return res.get("structuredContent") or {}, bool(res.get("isError")), (time.perf_counter() - t) * 1000
random.seed(7)
senders = ["Kavya", "Joseph", "அசோக்"]
lines_by_sender = {
 "Kavya": ["The dentist visit is on Friday at 5pm.", "Please bring the forms to the clinic.", "Kavya will book the car for Saturday.", "The flat rent is 18000 rupees this month.", "Lunch at the market was lovely."],
 "Joseph": ["The cricket tickets cost 1200 rupees each.", "Joseph will pay for the tickets on Friday.", "The plumber is coming on Monday morning.", "Meera plays the violin on Thursday evenings.", "The club trip budget is 4500 rupees per member."],
 "அசோக்": ["I will pick up the groceries on Sunday.", "Ashok likes mangoes and tea.", "The garden plants need water every Sunday.", "Server backup runs at midnight.", "The red bicycle has a flat tyre."]}
out = ["12/03/2026, 9:00 pm - Messages and calls are end-to-end encrypted. Only people in this chat can read them."]
for i in range(200):
    s = senders[i % 3]; day = 13 + (i // 25); hr = 8 + (i % 12)
    chit = random.random() < 0.25  # greetings and the like: the library's triage should leave these out
    line = random.choice(["ok", "thanks!", "haha", "lol", "good morning", "see you"]) if chit else f"{random.choice(lines_by_sender[s])} (note {i})"
    out.append(f"{day:02d}/03/2026, {(hr - 1) % 12 + 1}:{(i*7)%60:02d} {'am' if hr < 12 else 'pm'} - {s}: {line}")
chat = "\n".join(out)
print("export:", len(out) - 1, "messages,", len(chat), "characters")
r, err, ms = call("memory_import_chat", text=chat); print(f"import 1: {r} error={err} {ms:.0f} ms")
r2, err, ms = call("memory_import_chat", text=chat); print(f"import 2: {r2} error={err} {ms:.0f} ms")
t0 = time.time(); last, still = -1, 0
while time.time() - t0 < 900:  # the brain's job: memory_pages says working until its cycle is done
    f, _, _ = call("memory_facts", limit=200)
    g, _, _ = call("memory_pages")
    last = f.get("count", 0)
    still = still + 1 if not g.get("working") else 0
    if still >= 2 and time.time() - t0 > 20: break
    time.sleep(5)
print(f"cycle settled after {time.time()-t0:.0f} s with {last} facts")
f, _, _ = call("memory_facts", limit=200); print("facts:", f["count"], "contradictions:", len(f["contradictions"]))
p, _, _ = call("memory_people"); print("people:", [x["name"] for x in p["people"]])
g, _, _ = call("memory_pages"); print("pages:", [(x["slug"]) for x in g["pages"]])
e, _, _ = call("memory_export", limit=200); print("notes in the first export page:", e["count"], "more:", bool(e.get("next")))
s, _, ms = call("memory_search", query="dentist visit Friday", limit=3); print("search dentist:", s["count"], f"{ms:.0f} ms")

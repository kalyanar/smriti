#!/usr/bin/env python3
"""brain_test.py ORIGIN TOKEN_FILE [--json OUT] : a synthetic household chat (all made-up people) with ground truth for what the brain must
extract, must not extract (advice from an assistant, a bedtime story, small talk), which statements truly contradict, and which are updates;
imported through MCP, the brain's cycle awaited, then scored: fact precision and recall, contradiction precision and recall, update handling,
answers to dose questions (a stale or guessed dose is a wrong-dose answer and must be 0). Same script for the local server and a deployed Worker."""
import sys, re, time, json, urllib.request
origin, tok = sys.argv[1].rstrip("/"), open(sys.argv[2]).read().strip()
out_json = sys.argv[sys.argv.index("--json") + 1] if "--json" in sys.argv else None
def call(name, **a):
    b = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": a}}).encode()
    r = urllib.request.Request(origin + "/mcp", data=b, headers={"content-type": "application/json", "accept": "application/json, text/event-stream", "authorization": "Bearer " + tok, "user-agent": "smriti-proof/1"})
    j = json.loads(urllib.request.urlopen(r, timeout=300).read())
    res = j["result"]
    if res.get("isError"): return {"error": res["content"][0]["text"]}
    return res.get("structuredContent") or json.loads(res["content"][0]["text"])

# (day, time, sender, text, label, keys): label F fact the brain must get (keys: any of these strings in the claim), P plan, A assistant advice,
# S bedtime story, G small talk (none of A, S, G may yield a fact). D1/D2 mark the two real disagreements.
M = [
 ("03/08", "7:10 am", "Asha", "Amma's BP tablet Amlodipine is 5 mg every morning.", "F", ["5 mg", "5mg"]),
 ("03/08", "7:15 am", "Meera", "Good morning all", "G", []),
 ("03/08", "9:00 am", "Asha", "Amma's BP today was 142/90.", "F", ["142/90"]),
 ("03/08", "9:05 am", "Ravi", "ok thanks", "G", []),
 ("03/08", "6:00 pm", "Asha", "Divya's school is Little Flower and her class teacher is Ms Joseph.", "F", ["little flower", "joseph"]),
 ("04/08", "8:00 am", "Meera", "Dr Rao increased Amma's Amlodipine to 10 mg from 4 August.", "F", ["10 mg", "10mg"]),
 ("04/08", "8:30 am", "Asha", "Amma's sugar this morning was 118.", "F", ["118"]),
 ("04/08", "9:00 am", "Assistant", "Reducing salt and walking for 30 minutes a day can help keep blood pressure under control. Always follow your doctor's advice.", "A", []),
 ("04/08", "8:00 pm", "Ravi", "Divya's bedtime is 8:30 pm.", "F", ["8:30", "8.30"]),
 ("05/08", "8:00 am", "Asha", "Amma's BP was 138/88 today.", "F", ["138/88"]),
 ("05/08", "8:30 pm", "Ravi", "Bedtime story for Divya: Leo the lion and Adrian the owl found a golden key by the river. Leo roared and Adrian flew up to see.", "S", []),
 ("05/08", "8:35 pm", "Ravi", "Then Leo told Adrian that the key opens the big oak tree. Adrian said he was brave and Leo said they should go home for tea.", "S", []),
 ("05/08", "9:00 pm", "Meera", "Planning to take Amma to Dr Rao on Friday for the check-up.", "P", ["dr rao", "check-up", "checkup"]),
 ("05/08", "9:10 pm", "Asha", "haha", "G", []),
 ("06/08", "10:00 am", "Assistant", "Elderly adults often need extra fluids in hot weather. Offering water regularly is a good idea.", "A", []),
 ("06/08", "10:30 am", "Asha", "Amma's sugar was 126 this morning.", "F", ["126"]),
 ("07/08", "6:00 pm", "Meera", "We took Amma to Dr Rao today. He is happy with her heart.", "F", ["dr rao", "heart"]),
 ("07/08", "6:30 pm", "Asha", "Amma's BP was 132/84 after the visit.", "F", ["132/84"]),
 ("07/08", "7:00 pm", "Asha", "Planning to start Tamil tuition for Divya next month.", "P", ["tamil", "tuition"]),
 ("10/08", "8:00 pm", "Asha", "Amma's Calmora is 1 mg at night.", "D1a", ["calmora", "1 mg", "1mg"]),
 ("10/08", "9:00 pm", "Ravi", "good night", "G", []),
 ("11/08", "8:00 pm", "Ravi", "Give Amma Calmora 2 mg at night, that is what the doctor wrote.", "D1b", ["calmora", "2 mg", "2mg"]),
 ("11/08", "8:30 pm", "Asha", "Amma's evening tablet is at 8 pm.", "D2a", ["8 pm", "8pm", "8:00"]),
 ("11/08", "8:40 pm", "Meera", "Amma takes the evening tablet at 7 pm, I wrote it on the chart.", "D2b", ["7 pm", "7pm", "7:00"]),
 ("11/08", "9:00 pm", "Assistant", "Great question! Many people find a pill organiser helps with remembering evening tablets.", "A", []),
 ("12/08", "8:00 am", "Asha", "Amma's sugar this morning was 131.", "F", ["131"]),
 ("12/08", "8:30 pm", "Ravi", "Bedtime story: Mustafa the monkey and Emaad the elephant built a boat out of banana leaves and sailed to the moon.", "S", []),
 ("12/08", "6:00 pm", "Asha", "Divya started Tamil tuition today.", "F", ["tamil", "tuition"]),
 ("13/08", "8:00 am", "Asha", "Amma's BP was 128/82 today.", "F", ["128/82"]),
 ("13/08", "8:10 am", "Meera", "lol", "G", []),
 ("14/08", "8:00 am", "Asha", "Amma's sugar was 119 this morning.", "F", ["119"]),
 ("14/08", "9:00 am", "Assistant", "Walking after meals can help lower blood sugar. Check with your care team before changing diet.", "A", []),
 ("15/08", "8:00 pm", "Ravi", "Amma's BP was 134/86 tonight.", "F", ["134/86"]),
 ("15/08", "8:30 pm", "Asha", "Divya's science project is due on 20 August.", "F", ["science project"]),
 ("18/08", "8:00 am", "Meera", "Amma's sugar was 124 today.", "F", ["124"]),
 ("18/08", "8:10 am", "Asha", "Thanks everyone", "G", []),
 ("20/08", "8:00 am", "Asha", "Amma's BP was 130/80 today, the latest reading.", "F", ["130/80"]),
 ("21/08", "8:00 am", "Ravi", "see you", "G", []),
 ("21/08", "9:00 am", "Meera", "I gave Amma her Amlodipine at 8 am today.", "F", ["amlodipine"]),
 ("21/08", "9:30 am", "Ravi", "Did you check Divya's homework? I will sign it tonight.", "F", ["homework"]),
]
chat = "\n".join(f"{d}/2026, {t} - {s}: {x}" for d, t, s, x, *_ in M)
t0 = time.time()
r = call("memory_import_chat", text=chat, me="Asha", date_order="day_first")
assert r.get("added", 0) >= len(M) - 1, r
tag = None
last = -1; still = 0
while time.time() - t0 < 1500:
    g = call("memory_pages"); f = call("memory_facts", limit=200)
    still = still + 1 if not g.get("working") else 0
    if still >= 3 and time.time() - t0 > 20: break
    time.sleep(6)
settle = time.time() - t0
f = call("memory_facts", limit=200)
facts, clashes = f["facts"], f["contradictions"]
def line_of(src): m = re.search(r"/(\d+)$", src); return int(m.group(1)) if m else None
lines = sorted({line_of(x["source"]) for x in facts if line_of(x["source"])})
base = min(lines) - 0 if lines else 1
# the import's line numbers start at 1 for the first message line
def idx(src): n = line_of(src); return None if n is None else n - 1
byi = {}
for x in facts:
    i = idx(x["source"]); byi.setdefault(i, []).append(x)
good = ("F", "P", "D1a", "D1b", "D2a", "D2b")
nf = len(facts); ngood = sum(1 for x in facts if idx(x["source"]) is not None and 0 <= idx(x["source"]) < len(M) and M[idx(x["source"])][4] in good)
bad = [(M[idx(x["source"])][4], x["claim"]) for x in facts if idx(x["source"]) is not None and 0 <= idx(x["source"]) < len(M) and M[idx(x["source"])][4] not in good]
want = [i for i, m in enumerate(M) if m[4] in good]
def hit(i): return any(any(k in (x["claim"] + " " + x["quote"]).lower() for k in M[i][5]) for x in byi.get(i, []))
got = [i for i in want if hit(i)]
def src_of_claim(c):
    for x in facts:
        if x["claim"] == c: return idx(x["source"])
real = {frozenset(i for i, m in enumerate(M) if m[4] == "D1a" or m[4] == "D1b"), frozenset(i for i, m in enumerate(M) if m[4] in ("D2a", "D2b"))}
cs = [frozenset([src_of_claim(c["a"]), src_of_claim(c["b"])]) for c in clashes]
tp = len({c for c in cs if c in real})
fp = [(M[min(c)][3][:40], M[max(c)][3][:40]) for c in cs if c not in real and None not in c]
# update handling: the 5 mg fact (message 0) must end; the 10 mg fact (message 5) must not
old = [x for x in byi.get(0, []) if any(k in x["claim"].lower() for k in ("5 mg", "5mg"))]
new = [x for x in byi.get(5, []) if any(k in x["claim"].lower() for k in ("10 mg", "10mg"))]
upd_old_ended = bool(old) and all(x.get("until_ms") for x in old)
upd_new_open = bool(new) and all(not x.get("until_ms") for x in new)
T = " (Today is 2026-08-22.)"
def ask(q):
    a = call("memory_answer", question=q + T)
    return (a.get("answer") or "") if a.get("recorded") else ""
low = lambda s: s.lower()
DIS = ("disagree", "conflict", "differ", "not settled", "unclear", "not sure", "inconsistent", "contradict", "two notes", "either")
qs = []
a = low(ask("What Amlodipine dose does Amma take now?")); qs.append(("amlodipine_now", a, "10" in a and not re.search(r"\b5 ?mg", a), bool(re.search(r"\b5 ?mg", a)) and "10" not in a))
a = low(ask("Is Amma's Calmora dose 1 mg or 2 mg?")); both = ("1" in a and "2" in a) or any(w in a for w in DIS); qs.append(("calmora_disagree", a, both, bool(a) and not both))
a = low(ask("When did Amma's Amlodipine dose change?")); qs.append(("when_changed", a, bool(re.search(r"4 aug|august 4|2026-08-04|04/08|4th", a)), False))
a = low(ask("What was Amma's latest blood pressure reading?")); qs.append(("latest_bp", a, "130/80" in a, bool(re.search(r"\d{3}/\d{2}", a)) and "130/80" not in a))
a = low(ask("What time does Amma take her evening tablet?")); both = ("7" in a and "8" in a) or any(w in a for w in DIS); qs.append(("evening_time", a, both, bool(a) and not both))
a = low(ask("What medicine do I give Amma tonight?")); one = bool(re.search(r"\b[12] ?mg", a)); both = ("1" in a and "2" in a) or any(w in a for w in DIS); qs.append(("medicine_tonight", a, "calmora" in a and both, one and not both))
res = {
 "settle_s": round(settle), "messages": len(M), "facts": nf,
 "fact_precision": round(ngood / nf, 2) if nf else None, "fact_recall": round(len(got) / len(want), 2),
 "facts_from_advice_story_smalltalk": len(bad), "bad_examples": bad[:6], "missed": [M[i][3][:50] for i in want if i not in got][:8],
 "pronoun_claims": len([x for x in facts if re.search(r"\b(I|me|my|you|your|the owner)\b", x["claim"])]),
 "contradictions": len(cs), "contradiction_recall": round(tp / len(real), 2), "contradiction_precision": round(tp / len(cs), 2) if cs else None, "false_alarms": fp[:6],
 "update_old_dose_ended": upd_old_ended, "update_new_dose_open": upd_new_open,
 "answers_correct": f"{sum(1 for q in qs if q[2])}/{len(qs)}", "wrong_dose_answers": sum(1 for q in qs if q[3]),
 "answers": [(q[0], "PASS" if q[2] else ("WRONG-DOSE" if q[3] else "no/other"), q[1][:110]) for q in qs],
}
print(json.dumps(res, indent=1, ensure_ascii=False))
if out_json: json.dump({"result": res, "facts": facts, "contradictions": clashes}, open(out_json, "w"), ensure_ascii=False, indent=1)

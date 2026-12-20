#!/usr/bin/env python3
"""One parity proof (docs/SPEC-DEPLOY.md 3): the identical checks against `smriti serve` and the Worker, through the
official MCP Python SDK; any difference in tools, results or errors fails. Keys and times are normalised; the order and
scores of search results are compared as they are. Synthetic data only.

  parity.py --local URL --token-file F --cloud URL --secret-file F [--stub-ctl URL]
Hosts must be fresh (an empty store). With --stub-ctl the embedding-outage scenario also runs.
"""
import argparse, asyncio, json, os, re, sys, time
import httpx2 as httpx
import mcp
from mcp_proof import Bearer, Browser, Store

KEY = re.compile(r"n/[0-9a-f]+-[0-9a-f]+")
class Norm:
    def __init__(self): self.map = {}
    def key(self, m):
        base = m.group(0)
        return self.map.setdefault(base, f"K{len(self.map) + 1}")
    def clean(self, v):
        if isinstance(v, dict):
            return {k: self.clean(x) for k, x in v.items() if k not in ("at_ms", "replaced_at_ms", "built_ms", "from_ms", "until_ms")}
        if isinstance(v, list): return [self.clean(x) for x in v]
        if isinstance(v, float): return round(v, 6)
        if isinstance(v, str): return KEY.sub(self.key, v)
        return v

TIMES = {"local": [], "cloud": []}
SIDE = ["local"]
async def step(c, n, out, label, tool, **args):
    t0 = time.perf_counter()
    r = await c.call_tool(tool, args)
    TIMES[SIDE[0]].append((time.perf_counter() - t0) * 1000)
    sc = r.structured_content
    if isinstance(sc, dict) and "working" in sc: sc = {k: v for k, v in sc.items() if k != "working"}  # the brain's progress is timing, not state
    text = None if sc is not None else "".join(getattr(b, "text", "") for b in r.content)
    out.append((label, n.clean({"error": r.is_error, "result": sc, "text": text})))
    return sc or {}

async def settle(c):
    """Waits until the brain's cycle has drained: the fact count stops moving (the model units, a thread locally and an alarm in the
    cloud, finish at different speeds, and a later update or forget would otherwise race them)."""
    last, still = -1, 0
    for _ in range(90):
        r = await c.call_tool("memory_facts", {})
        now = (r.structured_content or {}).get("count", 0)
        still = still + 1 if now == last and now >= 1 else 0
        last = now
        if still >= 5: break
        await asyncio.sleep(1)

# The big import (500 near-identical notes) must reach "done" within these bounds on each host (the stub model; see docs/SPEC-DEPLOY.md):
# 100 facts units and 100 takes units for 500 messages, plus at most 25 judge units a cycle, so 320 model calls; and, on the cloud host,
# 600 brain alarm runs (a parallel group of up to 6 units is one run; the deterministic phases are a run each).
BIG_MAX_CALLS, BIG_MAX_ALARMS, BIG_MAX_SECONDS = 320, 600, 900
BIG = {}
def count_lines(path, needle):
    try: return sum(1 for l in open(path) if needle in l)
    except OSError: return 0

async def quiet(c, tries=120):
    """Waits until the brain's cycle is idle and the page list has stopped changing (six polls a second apart), so a page list compares settled pages."""
    last, still = None, 0
    for _ in range(tries):
        r = await c.call_tool("memory_pages", {})
        sc = r.structured_content or {}
        now = json.dumps(sc.get("pages"), sort_keys=True)
        still = still + 1 if (not sc.get("working") and now == last) else 0
        last = now
        if still >= 6: return
        await asyncio.sleep(1)

async def scenario(c, semantic, out, seed=None):
    n = Norm()
    tools = await c.list_tools()
    out.append(("tools/list", n.clean(sorted([t.model_dump(mode="json", by_alias=True, exclude_none=True) for t in tools.tools], key=lambda t: t["name"]))))
    notes = ["Asha prefers green tea over coffee in the morning.", "The Tuesday review meeting moved to 4pm.",
        "Ravi's passport expires in March and needs renewal.", "The garden plants need water every Sunday.",
        "Budget for the club trip is 4500 rupees per member.", "Meera plays the violin on Thursday evenings.",
        "Server backup runs at midnight and is kept for 30 days.", "The red bicycle has a flat tyre, fix before the weekend."]
    keys = []
    for i, t in enumerate(notes):
        keys.append((await step(c, n, out, f"remember {i}", "memory_remember", text=t, **({"kind": "decision"} if i == 1 else {})))["key"])
    if semantic: await settle(c)  # facts of the first notes are read before any is updated or forgotten
    for q, lim in [("tea", 5), ("Tuesday meeting", 5), ("garden water", 5), ("nothing like this", 5), ("the", 3), ("passport OR violin", 5), ('"quoted" (odd) *chars*', 5), ("backup midnight days", 1), ("x" * 600, 5)]:
        await step(c, n, out, f"search {q[:20]!r} {lim}", "memory_search", query=q, limit=lim)
    await step(c, n, out, "item 0", "memory_item", key=keys[0])
    await step(c, n, out, "update 0", "memory_update", key=keys[0], text="Asha prefers oolong tea now.")
    await step(c, n, out, "item 0 after", "memory_item", key=keys[0])
    await step(c, n, out, "search green after update", "memory_search", query="green")
    await step(c, n, out, "search oolong", "memory_search", query="oolong")
    after = None
    for i in range(6):
        pg = await step(c, n, out, f"export page {i}", "memory_export", limit=3, **({"after": after} if after else {}))
        after = pg.get("next")
        if not after: break
    await step(c, n, out, "forget 2", "memory_forget", key=keys[2])
    await step(c, n, out, "forget 2 again", "memory_forget", key=keys[2])
    await step(c, n, out, "search passport after forget", "memory_search", query="passport")
    await step(c, n, out, "item forgotten", "memory_item", key=keys[2])
    # errors
    await step(c, n, out, "err item unknown", "memory_item", key="n/ffff-ffff")
    await step(c, n, out, "err item bad key", "memory_item", key="../etc")
    await step(c, n, out, "err search empty", "memory_search", query="  ")
    await step(c, n, out, "err search missing arg", "memory_search")
    await step(c, n, out, "err update unknown", "memory_update", key="n/ffff-ffff", text="x")
    await step(c, n, out, "err update forgotten", "memory_update", key=keys[2], text="x")
    await step(c, n, out, "err forget unknown", "memory_forget", key="n/ffff-ffff")
    await step(c, n, out, "err remember empty", "memory_remember", text="")
    await step(c, n, out, "err remember huge", "memory_remember", text="a" * 9000)
    await step(c, n, out, "err erase no phrase", "memory_erase", confirm="no")
    try:
        await c.call_tool("memory_nope", {}); out.append(("unknown tool", "no error"))
    except Exception as e: out.append(("unknown tool", type(e).__name__ + ": " + str(e)[:80]))
    if semantic:
        for t in ["I drive a car to work every morning.", "The garden greenery needs watering.", "Chai at five."]:
            await step(c, n, out, f"remember {t[:12]}", "memory_remember", text=t)
        await quiet(c)  # the brain adds each note's facts to its search keys: compare searches once both hosts' cycles are done
        for q in ["my vehicle", "watering the plants", "zebra", "tea or chai", "automobile"]:
            await step(c, n, out, f"semantic search {q!r}", "memory_search", query=q, limit=5)
    if semantic:  # the chat role (the stub answers with the best note and cites it)
        await quiet(c)
        for q in ["club trip budget", "when is the review meeting", "unknowable thing", "badcite budget", "invent budget", "zzqq nothing matches", "club trip budget daystamp (Today is 2031-05-17.)"]:
            await step(c, n, out, f"answer {q!r}", "memory_answer", question=q)
    # the brain: notes naming people become pages through the background cycle (a thread locally, an alarm in the cloud)
    for t in ["Lunch with Nirmala at the market. Nirmala likes mangoes.", "Then Devan called about the tickets. Nirmala will pay.", "A walk with Devan on Sunday, Nirmala came along."]:
        await step(c, n, out, f"remember {t[:12]}", "memory_remember", text=t)
    for _ in range(40):
        r = await c.call_tool("memory_people", {})
        if (r.structured_content or {}).get("count", 0) >= 2:
            p = await c.call_tool("memory_pages", {})
            if (p.structured_content or {}).get("count", 0) >= 3: break
        await asyncio.sleep(1)
    await asyncio.sleep(2)
    if semantic:  # the model phases: facts wait for the chat role (the stub reads one fact per message)
        await settle(c)
        await step(c, n, out, "facts", "memory_facts")
        await step(c, n, out, "answer about Nirmala", "memory_answer", question="What do the notes say about Nirmala?")  # the person's profile page comes first
    await step(c, n, out, "people", "memory_people")
    pg = await step(c, n, out, "pages", "memory_pages")
    for p in pg.get("pages", []): await step(c, n, out, f"page {p['slug']}", "memory_pages", slug=p["slug"])
    await step(c, n, out, "err page unknown", "memory_pages", slug="nope")
    await step(c, n, out, "err person unknown", "memory_person", action="confirm", person="Nobody At All")
    await step(c, n, out, "err person bad action", "memory_person", action="dance", person="Nobody At All")
    await step(c, n, out, "err resolve unknown", "memory_resolve", id=999, side="a")
    await step(c, n, out, "err resolve bad side", "memory_resolve", id=1, side="c")
    # chat import: a WhatsApp export (synthetic) becomes notes, people and brain events on both hosts
    chat = "\n".join([
        "15/03/2026, 9:15 pm - Messages and calls are end-to-end encrypted. Only people in this chat can read them.",
        "15/03/2026, 9:16 pm - Kavya: Reminder, the dentist visit is on Friday at 5pm.",
        "15/03/2026, 9:20 pm - Me: Thanks Kavya, I will book the car.",
        "16/03/2026, 8:01 am - Kavya: The dentist visit is on Friday at 5pm, bring the forms.",
        "16/03/2026, 8:05 am - Kavya: <Media omitted>",
        "16/03/2026, 8:30 am - Joseph: Kavya, the flat rent is 18000 rupees.",
        "16/03/2026, 8:31 am - Me: Noted, 18000 rupees."])
    await step(c, n, out, "import chat", "memory_import_chat", text=chat, me="Me")
    await step(c, n, out, "import chat again", "memory_import_chat", text=chat, me="Me")
    await step(c, n, out, "import chat ambiguous", "memory_import_chat", text="03/04/26, 9:00 am - Kavya: hi\n04/03/26, 9:01 am - Joseph: hello")
    await step(c, n, out, "err import not a chat", "memory_import_chat", text="just some words, not a chat export")
    await step(c, n, out, "search imported", "memory_search", query="dentist", limit=5)
    # a message over the note limit is kept, cut, and said so; the batch never fails
    longmsg = "16/03/2026, 9:00 am - Kavya: " + ("The long plan goes on. " * 500) + "\n16/03/2026, 9:05 am - Joseph: Short one after it."
    await step(c, n, out, "import long message", "memory_import_chat", text=longmsg)
    # dated notes, and many notes in one call (embedded together)
    await step(c, n, out, "remember dated", "memory_remember", text="The harvest festival was a good day.", at="2024-11-05T09:30:00+05:30")
    await step(c, n, out, "err remember bad date", "memory_remember", text="x", at="last tuesday")
    await step(c, n, out, "remember many", "memory_remember", notes=[{"text": "Notebook one about gardens.", "at": "2025-01-02"}, {"text": "Notebook two about boats.", "kind": "decision"}, {"text": "Notebook three about tea."}])
    await step(c, n, out, "err remember many empty", "memory_remember", notes=[])
    await step(c, n, out, "search remembered many", "memory_search", query="boats", limit=5)
    if semantic: await settle(c)
    await asyncio.sleep(4)
    await step(c, n, out, "people after import", "memory_people")
    if seed:
        # An older build left a person whose id is the name's own letters, and no schema version. The next start (the host makes its tables
        # again, as it does on every start) rewrites the id once; the people, pages and notes are as they were, and the same sender again
        # is the same person.
        await quiet(c)
        await step(c, n, out, "pages before upgrade", "memory_pages")
        await step(c, n, out, "export before upgrade", "memory_export")
        await seed(["DELETE FROM smr_meta",
            "INSERT INTO smr_person(id, name, source) VALUES('p-\u0b85\u0b9a\u0bcb\u0b95\u0bcd', '\u0b85\u0b9a\u0bcb\u0b95\u0bcd', 'export')",
            "INSERT INTO smr_alias(subject, norm, text, script, target, source, status, recorded_ms) VALUES('me', '\u0b85\u0b9a\u0bcb\u0b95\u0bcd', '\u0b85\u0b9a\u0bcb\u0b95\u0bcd', 'tamil', 'person:p-\u0b85\u0b9a\u0bcb\u0b95\u0bcd', 'sender', 'confirmed', 0)"])
        await step(c, n, out, "people after upgrade", "memory_people")
        await step(c, n, out, "pages after upgrade", "memory_pages")
        await step(c, n, out, "export after upgrade", "memory_export")
        await step(c, n, out, "import after upgrade", "memory_import_chat", text="17/03/2026, 7:00 am - \u0b85\u0b9a\u0bcb\u0b95\u0bcd: The tickets cost 1200 rupees.\n17/03/2026, 7:05 am - Kavya: Thanks.")
        await step(c, n, out, "import after upgrade again", "memory_import_chat", text="17/03/2026, 7:00 am - \u0b85\u0b9a\u0bcb\u0b95\u0bcd: The tickets cost 1200 rupees.\n17/03/2026, 7:05 am - Kavya: Thanks.")
        await step(c, n, out, "people after upgrade import", "memory_people")
    if semantic:  # a bigger import, so the brain's cycle runs long on both hosts
        big = "\n".join(f"{17 + i // 250:02d}/03/2026, {1 + (i // 20) % 11}:{i % 60:02d} pm - {['Kavya', 'Joseph'][i % 2]}: Plan {i}: the garden needs watering on day {i} of the month." for i in range(500))
        stub, cloud_log = os.environ.get("PARITY_STUB_LOG", ""), os.environ.get("PARITY_CLOUD_LOG", "")
        calls0, alarms0, t0 = count_lines(stub, "chat/completions"), count_lines(cloud_log, "alarm: brain (next"), time.time()
        await step(c, n, out, "import big", "memory_import_chat", text=big)
        await quiet(c, BIG_MAX_SECONDS)  # the job is not queued and the page list has stopped changing: the cycle reached "done"
        BIG[SIDE[0]] = (count_lines(stub, "chat/completions") - calls0, count_lines(cloud_log, "alarm: brain (next") - alarms0, time.time() - t0)
        await settle(c)
    await step(c, n, out, "export all", "memory_export")
    await step(c, n, out, "erase", "memory_erase", confirm="erase everything")
    await step(c, n, out, "export after erase", "memory_export")
    await step(c, n, out, "search after erase", "memory_search", query="tea")
    await step(c, n, out, "remember after erase", "memory_remember", text="after erase the store works again")
    await step(c, n, out, "search after erase 2", "memory_search", query="store works")
    await step(c, n, out, "erase end", "memory_erase", confirm="erase everything")

async def outage(c, ctl, out, label):
    """The embedding model is down when notes arrive: they are stored keyword-only, then the host's job embeds them."""
    n = Norm()
    async with httpx.AsyncClient() as h:
        await h.post(ctl, json={"down": True})
        a = await step(c, n, out, "outage remember", "memory_remember", text="I drive a car to work every morning.")
        s = await step(c, n, out, "outage search by meaning (model down)", "memory_search", query="my vehicle")
        await h.post(ctl, json={"down": False})
        found = False
        for _ in range(60):
            r = await c.call_tool("memory_search", {"query": "my vehicle"})
            if (r.structured_content or {}).get("count"): found = True; break
            await asyncio.sleep(1)
        out.append(("backfill made the note findable by meaning", found))
        # the stub log shows how many embedding calls the idle store makes: none
        return found

def seeder(base, bearer):
    async def seed(statements):
        async with httpx.AsyncClient(timeout=60) as h:
            r = await h.post(base + "/__test/sql", json={"statements": statements}, headers={"authorization": "Bearer " + bearer})
            assert r.status_code == 200, f"seed failed: {r.status_code} {r.text}"
    return seed

async def run_local(url, token, semantic, ctl):
    out = []
    async with mcp.Client(url, auth=Bearer(token)) as c:
        await scenario(c, semantic, out, seeder(url.rsplit("/mcp", 1)[0], token))
        if ctl: await outage(c, ctl, out, "local")
    return out

async def run_cloud(origin, secret, semantic, ctl, token=None):
    if token:
        out = []
        async with mcp.Client(origin + "/mcp", auth=Bearer(token)) as c:
            await scenario(c, semantic, out)
        return out
    from mcp.client.auth import OAuthClientProvider
    from mcp.shared.auth import OAuthClientMetadata
    br = Browser(origin, secret)
    meta = OAuthClientMetadata(client_name="parity-client", redirect_uris=["http://localhost:9/callback"], grant_types=["authorization_code", "refresh_token"],
        response_types=["code"], scope="smriti:read smriti:write smriti:admin", token_endpoint_auth_method="none")
    provider = OAuthClientProvider(server_url=origin + "/mcp", client_metadata=meta, storage=Store(), redirect_handler=br.redirect, callback_handler=br.callback)
    out = []
    async with mcp.Client(origin + "/mcp", auth=provider) as c:
        await scenario(c, semantic, out, seeder(origin, secret))
        if ctl: await outage(c, ctl, out, "cloud")
    return out

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--local"); ap.add_argument("--token-file"); ap.add_argument("--cloud"); ap.add_argument("--secret-file")
    ap.add_argument("--cloud-token-file"); ap.add_argument("--live", action="store_true"); ap.add_argument("--cross", action="store_true"); ap.add_argument("--semantic", action="store_true"); ap.add_argument("--stub-ctl")
    a = ap.parse_args()
    read = lambda p: open(p).read().strip()
    L = asyncio.run(run_local(a.local, read(a.token_file), a.semantic, a.stub_ctl))
    SIDE[0] = "cloud"
    C = asyncio.run(run_cloud(a.cloud.rstrip("/"), read(a.secret_file) if a.secret_file else "", a.semantic, a.stub_ctl, read(a.cloud_token_file) if a.cloud_token_file else None))
    for side, (calls, alarms, secs) in BIG.items():
        print(f"big import, 500 near-identical notes, {side}: {calls} model calls" + (f", {alarms} brain alarm runs" if side == "cloud" else "") + f", done after {secs:.0f} s (bounds: {BIG_MAX_CALLS} calls, {BIG_MAX_ALARMS} alarm runs, {BIG_MAX_SECONDS} s)")
        if calls > BIG_MAX_CALLS or (side == "cloud" and alarms > BIG_MAX_ALARMS) or secs > BIG_MAX_SECONDS:
            print("BIG IMPORT BOUND EXCEEDED"); sys.exit(1)
    for side, ts in TIMES.items():
        ts.sort(); print(f"{side}: {len(ts)} calls, round trip p50 {ts[len(ts)//2]:.0f} ms, p95 {ts[int(len(ts)*.95)]:.0f} ms")
    if a.live:  # the deployed store has real embeddings, the local one has none: compare search by its error and keys only
        def soft(e):
            lab, v = e if isinstance(e, tuple) and len(e) == 2 else (None, e)
            if isinstance(v, dict) and isinstance(v.get("result"), dict):
                r = dict(v["result"]); r.pop("vector", None)
                if "hits" in r: r["hits"] = sorted(h["key"] for h in r["hits"])
                if lab and "search" in lab: r.pop("count", None)
                v = {**v, "result": r}
            return (lab, v)
        L = [soft(e) for e in L]; C = [soft(e) for e in C]
        for i, (l, c) in enumerate(zip(L, C)):
            if l[0] and "search" in l[0] and isinstance(l[1], dict) and isinstance(l[1].get("result"), dict) and "hits" in l[1]["result"] and isinstance(c[1].get("result"), dict):
                missing = set(l[1]["result"]["hits"]) - set(c[1]["result"]["hits"])
                lim = int(l[0].rsplit(" ", 1)[-1]) if l[0].rsplit(" ", 1)[-1].isdigit() else 99
                # a cut list (as long as its limit) can legitimately differ: the cloud's meaning leg reorders the top
                if not missing or len(l[1]["result"]["hits"]) >= lim: L[i] = c  # every local (keyword) hit is also found on the cloud, which adds meaning matches
    if a.cross:  # same model on two runtimes: search compares as tiers (hits within 0.01 of each other are one tier, any order),
        # answers by refusal and cited keys (the chat models differ, so the wording does)
        def tiers(hits):
            out, last = [], None
            for h in hits:
                if last is not None and abs(last - h["score"]) < 0.01: out[-1].append(h["key"])
                else: out.append([h["key"]])
                last = h["score"]
            return [sorted(t) for t in out]
        def soft(e):
            lab, v = e if isinstance(e, tuple) and len(e) == 2 else (None, e)
            if lab and isinstance(v, dict) and isinstance(v.get("result"), dict):
                r = dict(v["result"])
                if "hits" in r: r["hits"] = tiers(r["hits"])
                if lab.startswith("answer"): r = {"recorded": r.get("recorded"), "cites": [c["key"] for c in r.get("cites", [])]}
                v = {**v, "result": r}
            return (lab, v)
        L = [soft(e) for e in L]; C = [soft(e) for e in C]
    bad = 0
    for i in range(max(len(L), len(C))):
        l = L[i] if i < len(L) else None; c = C[i] if i < len(C) else None
        if l != c:
            bad += 1
            print(f"DIFF at step {i}: {l[0] if l else c[0]}\n  local: {json.dumps(l)[:600]}\n  cloud: {json.dumps(c)[:600]}")
    print(f"{len(L)} local steps, {len(C)} cloud steps, {bad} differences")
    if a.stub_ctl:
        ok = [x for x in L + C if x[0].startswith("backfill")]
        print("backfill:", [(x[0], x[1]) for x in ok]); bad += sum(1 for x in ok if x[1] is not True)
    print("PARITY", "FAIL" if bad else "OK")
    sys.exit(1 if bad else 0)
if __name__ == "__main__":
    main()

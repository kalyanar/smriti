#!/usr/bin/env python3
"""Runs the official MCP Python SDK against a Smriti host (docs/SPEC-DEPLOY.md 7). Synthetic notes only.

  mcp_proof.py http  URL --token-file F            local `smriti serve` (bearer)
  mcp_proof.py stdio BINARY --db FILE              local `smriti stdio`
  mcp_proof.py oauth URL --secret-file F           the Worker: OAuth 2.1 sign-in (a browser is played by this script)
  mcp_proof.py http  URL --token-file F --bench 5000   adds the latency run (seed N notes, 200 searches)
Secrets are read from files and never printed. Exit 1 on any failed check.
"""
import argparse, asyncio, json, re, statistics, sys, time, urllib.parse
import httpx2 as httpx
import mcp
from mcp.client.stdio import StdioServerParameters

failed = []
RAW = None
KEEP = False
SEM = False
def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + (f"  [{detail}]" if detail and not cond else ""))
    if not cond: failed.append(name)

class Bearer(httpx.Auth):
    def __init__(self, token): self.token = token
    def auth_flow(self, request):
        request.headers["Authorization"] = f"Bearer {self.token}"
        yield request

async def call(c, tool, **args):
    r = await c.call_tool(tool, args)
    return r, (r.structured_content or {})

async def scenario(c, bench):
    pre = await c.call_tool("memory_export", {})
    if (pre.structured_content or {}).get("count"):
        print("ABORT: the store is not empty; start from a fresh one"); sys.exit(2)
    tools = await c.list_tools()
    names = sorted(t.name for t in tools.tools)
    print("tools:", names)
    check("tools/list shows the tools", {"memory_remember", "memory_search", "memory_item", "memory_update", "memory_forget", "memory_export"} <= set(names))
    can_erase = "memory_erase" in names
    r, a = await call(c, "memory_remember", text="Asha prefers green tea over coffee.")
    k1 = a["key"]; check("remember returns a key", bool(k1))
    r, b = await call(c, "memory_remember", text="The Tuesday review meeting moved to 4pm.", kind="decision")
    k2 = b["key"]
    r, s = await call(c, "memory_search", query="green tea")
    check("search finds the note", s["count"] >= 1 and s["hits"][0]["key"] == k1, s)
    r, g = await call(c, "memory_item", key=k1)
    check("get returns the note", g["text"].startswith("Asha prefers") and g["state"] == "live", g)
    r, u = await call(c, "memory_update", key=k1, text="Asha prefers oolong tea now.")
    k1b = u["key"]; check("update returns a new key", k1b != k1, u)
    r, s = await call(c, "memory_search", query="green")
    check("old text is no longer found", not any("green" in h["text"] for h in s["hits"]), s)
    r, s = await call(c, "memory_search", query="oolong")
    check("new text is found", s["count"] >= 1 and s["hits"][0]["key"] == k1b, s)
    r, g = await call(c, "memory_item", key=k1)
    check("old version is history (replaced)", g["state"] == "replaced" and g["replaced_by"] == k1b, g)
    r, e = await call(c, "memory_export")
    check("export lists live and replaced notes", e["count"] == 3, e)
    r, f = await call(c, "memory_forget", key=k1b)
    check("forget destroys the note and its older version", f["forgotten"] == 2, f)
    r, g = await call(c, "memory_item", key=k1)
    check("forgotten body is gone", g["text"] == "" and g["state"] == "forgotten", g)
    r, s = await call(c, "memory_search", query="oolong")
    check("forgotten note is not searchable", not any("oolong" in h["text"] or h["key"] in (k1, k1b) for h in s["hits"]), s)
    r, e = await call(c, "memory_export")
    check("export has only what is left", e["count"] == 1 and e["notes"][0]["key"] == k2, e)
    r = await c.call_tool("memory_erase", {"confirm": "nope"}) if can_erase else None
    if can_erase:
        check("erase refuses without the phrase", r.is_error)
    if SEM: await semantic(c)
    if bench: await latency(c, bench)
    if can_erase and not KEEP:
        r, z = await call(c, "memory_erase", confirm="erase everything")
        check("erase destroys the store", z.get("erased") is True, z)
        r, e = await call(c, "memory_export")
        check("store is empty after erase", e["count"] == 0, e)
        r, k = await call(c, "memory_remember", text="after erase the store works again")
        check("store accepts notes after erase", bool(k.get("key")), k)
    else:
        print("SKIP erase (this sign-in has no admin scope)")

async def semantic(c):
    """Search by meaning: the query shares no word with the note it must find (needs an embedding model)."""
    r, a = await call(c, "memory_remember", text="I drive a car to work every morning.")
    check("remember stored a vector", a.get("vector") is True, a)
    r, b = await call(c, "memory_remember", text="The garden plants need water on Sundays.")
    r, s = await call(c, "memory_search", query="my vehicle", limit=3)
    check("vector leg used", s.get("vector") == "used", s)
    check("search by meaning finds the car note first", s["count"] >= 1 and "car" in s["hits"][0]["text"], s)
    r, s = await call(c, "memory_search", query="watering the greenery", limit=3)
    check("meaning search finds the garden note first", s["count"] >= 1 and "garden" in s["hits"][0]["text"], s)
    r, s = await call(c, "memory_search", query="tuesday review")
    check("keyword still finds its note", s["count"] >= 1 and "Tuesday" in s["hits"][0]["text"], s)
    for k in (a["key"], b["key"]): await call(c, "memory_forget", key=k)

WORDS = "garden train budget recipe doctor invoice holiday college bicycle contract piano violin server backup kitchen painting museum flight hotel pharmacy library coffee tea football cricket monsoon harvest festival wedding mortgage insurance passport visa tax laptop phone router printer camera lens".split()
async def latency(c, n):
    import random
    rnd = random.Random(7)
    t0 = time.time()
    for i in range(n):
        txt = " ".join(rnd.choices(WORDS, k=12)) + f" note{i}"
        await c.call_tool("memory_remember", {"text": txt})
    print(f"seeded {n} notes in {time.time()-t0:.1f}s")
    lat = []
    for i in range(300):
        q = " ".join(rnd.choices(WORDS, k=2))
        t = time.perf_counter()
        await c.call_tool("memory_search", {"query": q, "limit": 10})
        lat.append((time.perf_counter() - t) * 1000)
    if RAW:
        srv = []
        async with httpx.AsyncClient(headers=RAW[1]) as h:
            for i in range(300):
                q = " ".join(rnd.choices(WORDS, k=2))
                r = await h.post(RAW[0], json={"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "memory_search", "arguments": {"query": q, "limit": 10}}})
                m = re.search(r"store;dur=([0-9.]+)", r.headers.get("server-timing", "")) or re.search(r"dur=([0-9.]+)", r.headers.get("server-timing", ""))
                if m: srv.append(float(m.group(1)))
        if srv:
            srv = sorted(srv[20:]); print(f"LATENCY search server time ms (store time, Server-Timing): p50={srv[len(srv)//2]:.2f} p95={srv[int(len(srv)*.95)]:.2f} max={srv[-1]:.2f}")
    lat = lat[20:]  # warm-up out
    lat.sort()
    p = lambda x: lat[min(len(lat) - 1, int(len(lat) * x))]
    print(f"LATENCY search over {n}+ notes, client round trip ms: p50={p(.5):.1f} p95={p(.95):.1f} max={lat[-1]:.1f} (n={len(lat)})")

async def run_http(url, token, bench):
    async with mcp.Client(url, auth=Bearer(token)) as c:
        print("server:", c.server_info.name if hasattr(c, "server_info") and c.server_info else "?")
        await scenario(c, bench)

async def run_stdio(binary, db, bench):
    params = StdioServerParameters(command=binary, args=["stdio", "--db", db])
    async with mcp.Client(params) as c:
        await scenario(c, bench)

class Browser:
    """Plays the person: opens the consent page, types the setup secret, approves."""
    def __init__(self, origin, secret): self.origin, self.secret, self.code, self.last = origin, secret, None, None
    async def redirect(self, auth_url):
        async with httpx.AsyncClient(follow_redirects=False) as h:
            page = await h.get(auth_url)
            assert page.status_code == 200, page.text[:300]
            handle = re.search(r'const handle = ("[^"]+")', page.text); assert handle, "no consent handle"
            q = urllib.parse.urlsplit(auth_url).query
            # a browser sends the consent cookie back to localhost even though it is marked Secure
            ck = "; ".join(c.split(";")[0] for c in page.headers.get_list("set-cookie"))
            r = await h.post(self.origin + "/v1/oauth/authorize", headers={"origin": self.origin, "cookie": ck},
                json={"handle": json.loads(handle.group(1)), "decision": "approve", "secret": self.secret, "scopes": ["smriti:read", "smriti:write", "smriti:admin"], "query": "?" + q})
            assert r.headers.get("content-type","").startswith("application/json"), (r.status_code, r.text[:400]); body = r.json(); self.last = (r.status_code, body); assert "redirect" in body, body
            qs = urllib.parse.parse_qs(urllib.parse.urlsplit(body["redirect"]).query)
            self.code = (qs["code"][0], qs.get("state", [None])[0], qs.get("iss", [None])[0])
    async def callback(self):
        from mcp.shared.auth import AuthorizationCodeResult
        return AuthorizationCodeResult(code=self.code[0], state=self.code[1], iss=self.code[2])

class Store:
    def __init__(self): self.tokens = None; self.info = None
    async def get_tokens(self): return self.tokens
    async def set_tokens(self, t): self.tokens = t
    async def get_client_info(self): return self.info
    async def set_client_info(self, i): self.info = i

async def run_oauth(origin, secret, bench):
    from mcp.client.auth import OAuthClientProvider
    from mcp.shared.auth import OAuthClientMetadata
    # the wrong secret is refused
    br = Browser(origin, secret)
    meta = OAuthClientMetadata(client_name="proof-client", redirect_uris=["http://localhost:9/callback"], grant_types=["authorization_code", "refresh_token"],
        response_types=["code"], scope="smriti:read smriti:write smriti:admin", token_endpoint_auth_method="none")
    async with httpx.AsyncClient() as h:
        r = await h.post(origin + "/mcp", json={"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
        check("no token: 401 with a resource_metadata challenge", r.status_code == 401 and "resource_metadata" in r.headers.get("www-authenticate", ""), r.headers)
        r = await h.get(origin + "/.well-known/oauth-protected-resource/mcp")
        check("protected resource metadata is served", r.status_code == 200 and r.json().get("resource", "").endswith("/mcp"), r.text[:200])
    bad = Browser(origin, "not-the-secret")
    try:
        async with mcp.Client(origin + "/mcp", auth=OAuthClientProvider(server_url=origin + "/mcp", client_metadata=meta, storage=Store(), redirect_handler=bad.redirect, callback_handler=bad.callback)) as c0:
            await c0.list_tools(); refused = False
    except BaseException:
        refused = getattr(bad, "last", (0,))[0] == 403
    check("a wrong setup secret cannot approve a client", refused)
    provider = OAuthClientProvider(server_url=origin + "/mcp", client_metadata=meta, storage=Store(), redirect_handler=br.redirect, callback_handler=br.callback)
    async with mcp.Client(origin + "/mcp", auth=provider) as c:
        await scenario(c, bench)

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("mode"); ap.add_argument("target")
    ap.add_argument("--token-file"); ap.add_argument("--secret-file"); ap.add_argument("--db"); ap.add_argument("--bench", type=int, default=0); ap.add_argument("--keep", action="store_true"); ap.add_argument("--semantic", action="store_true")
    a = ap.parse_args()
    global RAW, KEEP, SEM
    KEEP = a.keep; SEM = a.semantic
    read = lambda p: open(p).read().strip()
    if a.mode == "http": RAW = (a.target, {"Authorization": "Bearer " + read(a.token_file)})
    if a.mode == "http": asyncio.run(run_http(a.target, read(a.token_file), a.bench))
    elif a.mode == "stdio": asyncio.run(run_stdio(a.target, a.db, a.bench))
    elif a.mode == "oauth": asyncio.run(run_oauth(a.target.rstrip("/"), read(a.secret_file), a.bench))
    print("RESULT", "FAIL " + ", ".join(failed) if failed else "all checks passed")
    sys.exit(1 if failed else 0)
if __name__ == "__main__":
    main()

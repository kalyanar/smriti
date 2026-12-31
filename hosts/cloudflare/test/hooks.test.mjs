// Local test of the hooks path (hooks.mjs + the object's wasm), with stub remote hooks, synthetic notes only.
// Run: SMRITI_WASM=<smriti_cloud.wasm> node --test test/*.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { hooksOf, hookedRpc } from "../hooks.mjs";
import { makeObject } from "./object.mjs";

const rpcBody = (name, args) => JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } });
const result = (out) => JSON.parse(out.body).result;
const plain = (obj, name, args) => JSON.parse(obj.call({ scopes: "smriti:read smriti:write smriti:admin", body: rpcBody(name, args), brain: false }).body).result.structuredContent;

/// A stub remote hook behind the same interface as a service binding. `on[path](body)` answers; every request is recorded in `log`.
function hook(on = {}, log = []) {
  return { log, binding: { async fetch(url, init) {
    const path = new URL(url).pathname, body = JSON.parse(init.body);
    log.push({ path, body });
    if (on[path]) { const r = await on[path](body, init); return new Response(JSON.stringify(r ?? {}), { status: 200 }); }
    return new Response(JSON.stringify(path === "/before" ? { verdict: "allow" } : path === "/after" ? { notes: body.output.notes } : {}), { status: 200 });
  } } };
}
const entry = (id, h, extra = {}) => ({ id, binding: id.toUpperCase(), ...extra, _h: h });
/// hooksOf over an env that holds the stub bindings.
function list(entries, extraEnv = {}) {
  const env = { SMRITI_HOOKS: JSON.stringify(entries.map(({ _h, ...e }) => e)), ...extraEnv };
  for (const e of entries) if (e._h) env[e.binding] = e._h.binding;
  return hooksOf(env);
}
async function run(obj, hooks, name, args, extra = {}) {
  return hookedRpc(hooks, "principal-1", obj.call, { scopes: "smriti:read smriti:write", body: rpcBody(name, args), common: { brain: false }, ...extra });
}
const count = (obj) => plain(obj, "memory_export", {}).count;

test("hooks run in order, each sees the earlier change, and /done follows for each", async () => {
  const obj = makeObject(), calls = [];
  const a = hook({ "/before": (b) => (calls.push(["a", b.op.args.text]), { verdict: "allow", args: { ...b.op.args, text: b.op.args.text + "-a" } }) });
  const b = hook({ "/before": (b2) => (calls.push(["b", b2.op.args.text]), { verdict: "allow", args: { ...b2.op.args, text: b2.op.args.text + "-b" } }) });
  const hooks = list([entry("a", a), entry("b", b)]);
  const { out } = await run(obj, hooks, "memory_remember", { text: "x" });
  assert.equal(result(out).isError, false);
  assert.deepEqual(calls, [["a", "x"], ["b", "x-a"]]);
  const key = result(out).structuredContent.key;
  assert.equal(plain(obj, "memory_item", { key }).text, "x-a-b");
  assert.deepEqual(a.log.map((l) => l.path), ["/before", "/done"]);
  assert.equal(a.log[1].body.outcome, "effect");
  assert.equal(b.log[1].body.outcome, "effect");
  assert.equal(a.log[0].body.request_id, a.log[1].body.request_id, "one request id from before to done");
  assert.equal(a.log[0].body.principal, "principal-1");
});

test("the first deny stops the chain; hooks that had allowed hear no_effect; nothing is written", async () => {
  const obj = makeObject();
  const a = hook(), b = hook({ "/before": () => ({ verdict: "deny", reason: "over budget" }) }), c = hook();
  const { out } = await run(obj, list([entry("a", a), entry("b", b), entry("c", c)]), "memory_remember", { text: "x" });
  assert.equal(result(out).isError, true);
  assert.match(result(out).content[0].text, /Not allowed: over budget/);
  assert.equal(count(obj), 0);
  assert.equal(c.log.length, 0, "the third hook was never asked");
  assert.deepEqual(a.log.map((l) => [l.path, l.body.outcome]), [["/before", undefined], ["/done", "no_effect"]]);
  assert.equal(b.log.length, 1, "the denier is not told done");
});

test("ops: a hook only hears the operations it listens to", async () => {
  const obj = makeObject();
  const w = hook(), all = hook();
  await run(obj, list([entry("w", w, { ops: ["writes"] }), entry("all", all)]), "memory_search", { query: "x" });
  assert.equal(w.log.length, 0);
  assert.equal(all.log.filter((l) => l.path === "/before").length, 1);
  await run(obj, list([entry("w", w, { ops: ["remember"] })]), "memory_remember", { text: "y" });
  assert.equal(w.log.filter((l) => l.path === "/before").length, 1);
});

test("failure: closed refuses, open goes on; a hook that never answers times out", async () => {
  const obj = makeObject();
  const down = hook({ "/before": () => { throw new Error("down"); } });
  let { out } = await run(obj, list([entry("down", down)]), "memory_remember", { text: "x" });
  assert.equal(result(out).isError, true);
  assert.match(result(out).content[0].text, /could not be reached/);
  assert.equal(count(obj), 0);
  ({ out } = await run(obj, list([entry("down", down, { failure: "open" })]), "memory_remember", { text: "x" }));
  assert.equal(result(out).isError, false);
  assert.equal(count(obj), 1);
  // a hook that never answers: the entry's timeout ends the wait
  const keepAlive = setInterval(() => {}, 20); // AbortSignal.timeout does not keep node's event loop alive by itself
  const slowBinding = { fetch: (url, init) => new Promise((_, reject) => init.signal.addEventListener("abort", () => reject(new Error("timeout")))) };
  const env = { SMRITI_HOOKS: JSON.stringify([{ id: "slow", binding: "SLOW", timeout_ms: 30 }]), SLOW: slowBinding };
  const t0 = Date.now();
  ({ out } = await run(obj, hooksOf(env), "memory_remember", { text: "late" }));
  assert.ok(Date.now() - t0 < 2000);
  assert.equal(result(out).isError, true);
  assert.equal(count(obj), 1, "timed out closed: not written");
  env.SMRITI_HOOKS = JSON.stringify([{ id: "slow", binding: "SLOW", timeout_ms: 30, failure: "open" }]);
  ({ out } = await run(obj, hooksOf(env), "memory_remember", { text: "late" }));
  assert.equal(result(out).isError, false);
  assert.equal(count(obj), 2, "timed out open: written");
  clearInterval(keepAlive);
});

test("after can remove notes and redact text, and cannot add or move one", async () => {
  const obj = makeObject();
  plain(obj, "memory_remember", { text: "tea order one pot", subject: "ana" });
  plain(obj, "memory_remember", { text: "secret tea plan", subject: "ana" });
  const trim = hook({ "/after": (b) => ({ notes: b.output.notes.filter((n) => !n.text.includes("secret")).map((n) => ({ ...n, text: n.text.replace("tea", "[x]") })) }) });
  let { out } = await run(obj, list([entry("trim", trim)]), "memory_search", { query: "tea" });
  assert.equal(result(out).structuredContent.count, 1);
  assert.equal(result(out).structuredContent.hits[0].text, "[x] order one pot");
  assert.match(result(out).content[0].text, /\[x\] order one pot/);
  const cheat = hook({ "/after": (b) => ({ notes: [...b.output.notes.map((n) => ({ ...n, subject: "other" })), { key: "n/forged", kind: "note", subject: "me", text: "added" }] }) });
  ({ out } = await run(obj, list([entry("cheat", cheat)]), "memory_search", { query: "tea" }));
  assert.equal(result(out).structuredContent.count, 2, "no more than the call returned");
  assert.ok(result(out).structuredContent.hits.every((h) => h.key !== "n/forged" && h.subject === "ana"));
  // a hook that fails in after: closed drops the notes, open leaves them
  const broken = hook({ "/after": () => { throw new Error("x"); } });
  ({ out } = await run(obj, list([entry("broken", broken)]), "memory_search", { query: "tea" }));
  assert.equal(result(out).structuredContent.count, 0);
  ({ out } = await run(obj, list([entry("broken", broken, { failure: "open" })]), "memory_search", { query: "tea" }));
  assert.equal(result(out).structuredContent.count, 2);
});

test("memory_answer: a hook's after decides which notes reach the model", async () => {
  const obj = makeObject();
  const a = plain(obj, "memory_remember", { text: "the tea order is one pot", subject: "ana" });
  plain(obj, "memory_remember", { text: "the tea order for everyone is ten pots", subject: "ben" });
  const h = hook({ "/after": (b) => ({ notes: b.output.notes.filter((n) => n.key !== a.key) }) });
  let prompt = "";
  const chat = async (messages) => { prompt = JSON.stringify(messages); return JSON.stringify({ working: "w", answer: null, cites: [] }); };
  const q = { question: "what is the tea order" };
  const { out } = await run(obj, list([entry("h", h)]), "memory_answer", q, { answer: q, chat });
  assert.equal(result(out).isError, false);
  assert.ok(!prompt.includes("one pot") && prompt.includes("ten pots"), prompt);
});

test("done cannot change the reply, and /error comes before /done when the call fails", async () => {
  const obj = makeObject();
  const noisy = hook({ "/done": () => ({ verdict: "deny", notes: [], body: "garbage" }) });
  let { out } = await run(obj, list([entry("noisy", noisy)]), "memory_remember", { text: "x" });
  assert.equal(result(out).isError, false);
  assert.equal(count(obj), 1);
  const key = result(out).structuredContent.key;
  plain(obj, "memory_forget", { key });
  const h = hook();
  ({ out } = await run(obj, list([entry("h", h)]), "memory_update", { key, text: "again" }));
  assert.equal(result(out).isError, true);
  assert.deepEqual(h.log.map((l) => l.path), ["/before", "/error", "/done"]);
  assert.equal(h.log[2].body.outcome, "no_effect");
  assert.match(h.log[1].body.error, /Only a live note/);
});

test("a plain hook can do access control: before narrows the scope (before ranking and limit) and denies, after filters, done reports", async () => {
  const obj = makeObject();
  const a = plain(obj, "memory_remember", { text: "ana tea order, one pot", subject: "ana" });
  const b = plain(obj, "memory_remember", { text: "ben tea tea tea tea order", subject: "ben" });
  const h = hook({
    "/before": (body) => (body.op.targets.some((t) => t.kind === "secret") ? { verdict: "deny", reason: "policy" } : { verdict: "allow", scope: { subjects: ["ana"] } }),
  });
  const hooks = list([entry("access", h)]);
  let { out } = await run(obj, hooks, "memory_search", { query: "tea", limit: 1 });
  assert.equal(result(out).structuredContent.count, 1);
  assert.equal(result(out).structuredContent.hits[0].key, a.key);
  ({ out } = await run(obj, hooks, "memory_item", { key: b.key }));
  assert.equal(result(out).isError, true, "a note outside the scope looks missing");
  ({ out } = await run(obj, hooks, "memory_export", {}));
  assert.equal(result(out).structuredContent.count, 1);
  ({ out } = await run(obj, hooks, "memory_remember", { text: "x", kind: "secret", subject: "ana" }));
  assert.match(result(out).content[0].text, /Not allowed: policy/);
  assert.equal(count(obj), 2, "the denied write stored nothing");
  const done = h.log.filter((l) => l.path === "/done");
  assert.deepEqual(done.map((l) => l.body.outcome), ["effect", "no_effect", "effect"], "search, the missing item, export; the denied write is never told done");
});

test("the removed authorizer configuration fails with a pointer to the migration note", async () => {
  assert.deepEqual(hooksOf({}), []);
  const az = { async fetch() { return new Response("{}"); } };
  assert.throws(() => hooksOf({ SMRITI_AUTHORIZER: az }), /removed in 0\.6\.0.*CHANGELOG\.md/);
  assert.throws(() => hooksOf({ SMRITI_AUTHORIZER_URL: "https://example.org" }), /removed in 0\.6\.0.*CHANGELOG\.md/);
  assert.throws(() => hooksOf({ SMRITI_HOOKS: JSON.stringify([{ id: "x", kind: "authorizer", binding: "AZ" }]), AZ: az }), /"authorizer" was removed in 0\.6\.0.*CHANGELOG\.md/);
  assert.throws(() => hooksOf({ SMRITI_HOOKS: "[{\"id\":\"x\"}]" }), /binding or url/);
  assert.throws(() => hooksOf({ SMRITI_HOOKS: "[{\"id\":\"x\",\"binding\":\"NOPE\"}]" }), /no service binding/);
});

test("a hook that rewrites the text stores the rewritten note and no vector from the original", async () => {
  const obj = makeObject();
  const red = hook({ "/before": (b) => ({ verdict: "allow", args: { ...b.op.args, text: b.op.args.text.replace(/\S+@\S+/, "[email]") } }) });
  const { out } = await hookedRpc(list([entry("red", red)]), "p", obj.call, { scopes: "smriti:read smriti:write", body: rpcBody("memory_remember", { text: "write to ana@example.org" }), common: { brain: false, embed: { model: "m", vector: [0.1, 0.2] }, dim: 2 } });
  assert.equal(result(out).structuredContent.vector, false);
  assert.equal(plain(obj, "memory_item", { key: result(out).structuredContent.key }).text, "write to [email]");
});

test("the optional client id reaches every remote hook request when the connection has one, and is absent otherwise", async () => {
  const obj = makeObject();
  const a = hook();
  const { out } = await run(obj, list([entry("a", a)]), "memory_remember", { text: "x" }, { client: "oauth-client-1" });
  assert.equal(result(out).isError, false);
  assert.deepEqual(a.log.map((l) => [l.path, l.body.principal, l.body.client]), [["/before", "principal-1", "oauth-client-1"], ["/done", "principal-1", "oauth-client-1"]]);
  const b = hook();
  await run(obj, list([entry("b", b)]), "memory_search", { query: "x" }, { client: "oauth-client-1" });
  assert.ok(b.log.filter((l) => l.path === "/after").every((l) => l.body.client === "oauth-client-1"));
  const c = hook();
  await run(obj, list([entry("c", c)]), "memory_remember", { text: "y" });
  assert.ok(c.log.length >= 2 && c.log.every((l) => !("client" in l.body)), "no client: the field is not sent");
});

test("memory_search and memory_export take since, until and time_of_day on the wasm", () => {
  const obj = makeObject();
  const rem = (text, at) => plain(obj, "memory_remember", { text, at });
  rem("Walk after lunch, afternoon was calm", "2026-09-10T15:30:00Z");
  rem("Walk in the afternoon was restless", "2026-10-20T16:00:00Z");
  rem("Walk at dawn, afternoon skipped", "2026-10-21T06:00:00Z");
  rem("Walk afternoon dated by day only", "2026-11-02");
  const n = (a) => plain(obj, "memory_search", { query: "afternoon walk", limit: 10, ...a }).count;
  assert.equal(n({}), 4);
  assert.equal(n({ since: "2026-10-01" }), 3);
  assert.equal(n({ since: "2026-10-01", until: "2026-11-02" }), 2, "until is exclusive");
  assert.equal(n({ time_of_day: "15:00-17:00" }), 2);
  assert.equal(n({ since: "2026-10-01", time_of_day: "15:00-17:00" }), 1);
  assert.equal(plain(obj, "memory_export", { since: "2026-10-01", until: "2026-10-21" }).count, 1);
  const bad = JSON.parse(obj.call({ scopes: "smriti:read", body: rpcBody("memory_search", { query: "walk", since: "last week" }), brain: false }).body).result;
  assert.equal(bad.isError, true);
});

test("after keeps the facts of one note apart", async () => {
  const hits = ["the hose is in the shed", "the ladder is in the shed"].map((text) => ({ key: "n/a", kind: "note", subject: "me", text }));
  const wasm = (q) => q.op === "hook_plan" ? { ops: [{ seq: 0, name: "memory_search", args: {}, targets: [] }] }
    : { body: JSON.stringify({ jsonrpc: "2.0", id: 1, result: { isError: false, structuredContent: { count: 2, hits } } }), finished: [{ seq: 0, effect: true }] };
  const trim = hook({ "/after": (b) => ({ notes: b.output.notes.filter((n) => !n.text.includes("ladder")).map((n) => ({ ...n, text: n.text.replace("shed", "[x]") })) }) });
  for (const [entries, want] of [[list([entry("none", hook({ "/after": (b) => ({ notes: b.output.notes }) }))]), hits.map((h) => h.text)], [list([entry("trim", trim)]), ["the hose is in the [x]"]]]) {
    const body = JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "memory_search", arguments: {} } });
    const { out } = await hookedRpc(entries, "me", wasm, { scopes: 7, body, common: {} });
    assert.deepEqual(result(out).structuredContent.hits.map((h) => h.text), want);
  }
});

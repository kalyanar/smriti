// The delete notification on the Worker (webhook.mjs + the object's wasm), over node:sqlite, with a stub endpoint. Synthetic notes only.
// Run: SMRITI_WASM=<smriti_cloud.wasm> node --test test/*.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { makeRelay, webhookConfig, signature } from "../webhook.mjs";
import { makeObject } from "./object.mjs";

const body = (name, args) => JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } });
const SCOPES = "smriti:read smriti:write smriti:admin";

/// A store plus a relay wired as the Worker wires them: the wasm call carries `delete_webhook` when configured, `after` follows each call.
function rig(env, endpoint) {
  const obj = makeObject(), pending = [];
  const clock = { t: 1_700_000_000_000 };
  const relay = makeRelay({ env, wasm: obj.call, waitUntil: (p) => pending.push(p), fetchFn: endpoint, now: () => clock.t, sleep: async () => {}, retryGapMs: 30000 });
  const rpc = (name, args) => {
    relay.before();
    const out = obj.call({ scopes: SCOPES, body: body(name, args), brain: false, ...(relay.configured ? { delete_webhook: true } : {}) });
    relay.after(out);
    return JSON.parse(out.body).result.structuredContent;
  };
  const settle = async () => { while (pending.length) await pending.shift(); };
  return { obj, relay, rpc, settle, clock };
}
/// An endpoint stub: records requests; `answer(n)` is the status for the nth request.
function endpoint(answer = () => 200) {
  const calls = [];
  const fn = async (url, init) => { calls.push({ url, headers: init.headers, body: init.body }); const status = answer(calls.length); return new Response("", { status }); };
  return Object.assign(fn, { calls });
}
const ENV = { SMRITI_DELETE_WEBHOOK_URL: "https://hooks.example/deleted", SMRITI_DELETE_WEBHOOK_SECRET: "s3cret" };
const outbox = (obj) => obj.call({ op: "webhook_status" });

test("no URL configured: no call, and the wasm is not even asked for the notes", async () => {
  const ep = endpoint();
  const r = rig({}, ep);
  assert.equal(r.relay.configured, false);
  const k = r.rpc("memory_remember", { text: "x", subject: "asha" }).key;
  const out = r.obj.call({ scopes: SCOPES, body: body("memory_forget", { key: k }), brain: false });
  assert.deepEqual(out.webhook, []);
  r.relay.after(out); await r.settle();
  assert.equal(ep.calls.length, 0);
  assert.equal(webhookConfig({ SMRITI_DELETE_WEBHOOK_URL: "ftp://x" }), null);
});

test("a delete posts the exact body with a valid HMAC signature, and writes no extra row", async () => {
  const ep = endpoint(), r = rig(ENV, ep);
  const k = r.rpc("memory_remember", { text: "green tea", subject: "asha", kind: "preference" }).key;
  const hit = r.rpc("memory_search", { query: "green" }).hits[0];
  r.rpc("memory_forget", { key: k });
  await r.settle();
  assert.equal(ep.calls.length, 1);
  const c = ep.calls[0];
  assert.equal(c.url, ENV.SMRITI_DELETE_WEBHOOK_URL);
  const ev = JSON.parse(c.body);
  assert.deepEqual(Object.keys(ev).sort(), ["at", "event", "id", "notes"]);
  assert.equal(ev.event, "note.deleted");
  assert.equal(ev.at, Math.floor(Date.now() / 1000), "unix seconds");
  assert.match(ev.id, /^[0-9a-f]{32}$/);
  assert.deepEqual(ev.notes, [{ kind: hit.kind, subject: hit.subject, key: hit.key }]);
  assert.deepEqual(Object.keys(ev.notes[0]).sort(), ["key", "kind", "subject"]);
  const want = "sha256=" + createHmac("sha256", "s3cret").update(c.body).digest("hex");
  assert.equal(c.headers["x-smriti-signature"], want);
  assert.equal(await signature("s3cret", c.body), want);
  assert.deepEqual(outbox(r.obj), { waiting: 0, dropped: 0 }, "delivered at once: no outbox row");
  assert.equal(r.obj.db.prepare("select count(*) c from sqlite_master where name = 'smr_webhook_outbox'").get().c, 0, "not even the table");
});

test("a changed text sends one signed note.updated naming the note; a new key or the same text sends nothing; no extra rows", async () => {
  const ep = endpoint(), r = rig(ENV, ep);
  const k = r.rpc("memory_remember", { text: "first", subject: "asha", kind: "preference" }).key;
  const kSame = r.rpc("memory_update", { key: k, text: "first" }).key;
  await r.settle();
  assert.equal(ep.calls.length, 0, "a new key, and the same text again, send nothing");
  r.rpc("memory_update", { key: kSame, text: "second" });
  await r.settle();
  assert.equal(ep.calls.length, 1);
  const c = ep.calls[0], ev = JSON.parse(c.body);
  assert.deepEqual(Object.keys(ev), ["id", "at", "event", "notes"]);
  assert.equal(ev.event, "note.updated");
  assert.deepEqual(ev.notes, [{ kind: "preference", subject: "asha", key: kSame }]);
  assert.ok(!c.body.includes("second") && !c.body.includes("first"), "never the text");
  assert.equal(c.headers["x-smriti-signature"], "sha256=" + createHmac("sha256", "s3cret").update(c.body).digest("hex"));
  assert.deepEqual(outbox(r.obj), { waiting: 0, dropped: 0 });
  assert.equal(r.obj.db.prepare("select count(*) c from sqlite_master where name = 'smr_webhook_outbox'").get().c, 0, "no table, no row");
});

test("with no URL an update builds no event", async () => {
  const r = rig({}, endpoint());
  const k = r.rpc("memory_remember", { text: "first", subject: "asha" }).key;
  const out = r.obj.call({ scopes: SCOPES, body: body("memory_update", { key: k, text: "second" }), brain: false });
  assert.deepEqual(out.webhook, []);
});

test("an erase of 250 notes is batched 100/100/50", async () => {
  const ep = endpoint(), r = rig(ENV, ep);
  const notes = Array.from({ length: 250 }, (_, i) => ({ text: `note ${i}`, subject: "asha" }));
  for (let i = 0; i < 250; i += 100) r.rpc("memory_remember", { notes: notes.slice(i, i + 100) });
  r.rpc("memory_erase", { confirm: "erase everything" });
  await r.settle();
  assert.deepEqual(ep.calls.map((c) => JSON.parse(c.body).notes.length), [100, 100, 50]);
  assert.equal(new Set(ep.calls.map((c) => JSON.parse(c.body).id)).size, 3);
});

test("a failing endpoint never blocks the delete; 1+3 tries, then one outbox row, retried on a later request", async () => {
  let up = false;
  const ep = endpoint(() => (up ? 200 : 500)), r = rig(ENV, ep);
  const k = r.rpc("memory_remember", { text: "x", subject: "asha" }).key;
  const forgot = r.rpc("memory_forget", { key: k });
  assert.equal(forgot.forgotten, 1, "the delete itself succeeded without waiting for the endpoint");
  await r.settle();
  assert.equal(ep.calls.length, 4, "1 try + 3 retries");
  assert.deepEqual(outbox(r.obj), { waiting: 1, dropped: 0 });
  // a request before the retry gap does nothing
  r.rpc("memory_search", { query: "x" }); await r.settle();
  assert.equal(ep.calls.length, 4);
  // the endpoint comes back; the next request after the gap sends it (once) and empties the outbox
  up = true; r.clock.t += 31_000;
  r.obj.db.exec("update smr_webhook_outbox set next_ms = 0");
  r.rpc("memory_search", { query: "x" }); await r.settle();
  assert.equal(ep.calls.length, 5);
  assert.equal(JSON.parse(ep.calls[4].body).id, JSON.parse(ep.calls[0].body).id, "the same event id: the receiver can drop duplicates");
  assert.deepEqual(outbox(r.obj), { waiting: 0, dropped: 0 });
  // and then a quiet store asks nothing more
  r.rpc("memory_search", { query: "x" }); await r.settle();
  assert.equal(ep.calls.length, 5);
});

test("an endpoint that stays down: the rest of a batch goes straight to the outbox, which stays bounded", async () => {
  const ep = endpoint(() => 503), r = rig(ENV, ep);
  const notes = Array.from({ length: 100 }, (_, i) => ({ text: `n ${i}`, subject: "asha" }));
  for (let i = 0; i < 12; i++) r.rpc("memory_remember", { notes });
  r.rpc("memory_erase", { confirm: "erase everything" });
  await r.settle();
  assert.equal(ep.calls.length, 4, "only the first event is tried; the endpoint is known to be down");
  assert.deepEqual(outbox(r.obj), { waiting: 12, dropped: 0 });
  // fill past the bound: 1,000 kept, the oldest dropped and counted
  for (let i = 0; i < 1010; i++) r.obj.call({ op: "webhook_put", id: `x${String(i).padStart(5, "0")}`, body: "{}" });
  const s = outbox(r.obj);
  assert.equal(s.waiting, 1000);
  assert.equal(s.dropped, 22);
});

test("service binding: delivery goes through the binding's fetch, not the global one", async () => {
  const ep = endpoint(), viaBinding = endpoint();
  const r = rig({ ...ENV, SMRITI_DELETE_WEBHOOK_SERVICE: "RECEIVER", RECEIVER: { fetch: viaBinding } }, ep);
  const k = r.rpc("memory_remember", { text: "green tea", subject: "asha" }).key;
  r.rpc("memory_forget", { key: k });
  await r.settle();
  assert.equal(viaBinding.calls.length, 1);
  assert.equal(viaBinding.calls[0].url, ENV.SMRITI_DELETE_WEBHOOK_URL);
  assert.ok(viaBinding.calls[0].headers["x-smriti-signature"]);
  assert.equal(ep.calls.length, 0);
});

test("service binding named but missing: the global fetch is used", async () => {
  const ep = endpoint();
  const r = rig({ ...ENV, SMRITI_DELETE_WEBHOOK_SERVICE: "RECEIVER" }, ep);
  const k = r.rpc("memory_remember", { text: "green tea", subject: "asha" }).key;
  r.rpc("memory_forget", { key: k });
  await r.settle();
  assert.equal(ep.calls.length, 1);
});

test("a non-2xx status is logged (status only) and the event is parked", async () => {
  const ep = endpoint(() => 403), r = rig(ENV, ep);
  const logs = [], orig = console.log;
  console.log = (...a) => logs.push(a.join(" "));
  try {
    const k = r.rpc("memory_remember", { text: "green tea", subject: "asha" }).key;
    r.rpc("memory_forget", { key: k });
    await r.settle();
  } finally { console.log = orig; }
  assert.ok(logs.includes("delete webhook: receiver answered 403"));
  assert.ok(!logs.some((l) => l.includes("s3cret")));
  assert.ok(r.relay.state().pending);
});

test("a delete under configured hooks (the path the Worker takes) is reported, and the call that reaches the wasm carries delete_webhook", async () => {
  const { hookedRpc } = await import("../hooks.mjs");
  const ep = endpoint(), r = rig(ENV, ep);
  const k = r.rpc("memory_remember", { text: "green tea", subject: "asha", kind: "preference" }).key;
  const hit = r.rpc("memory_search", { query: "green" }).hits[0];
  const hook = { id: "h", failure: "closed", covers: () => true, post: async (path) => (path === "/before" ? { verdict: "allow" } : {}) };
  const seen = [];
  const wasm = (o) => { seen.push(o); return r.obj.call(o); };
  const common = { brain: false, ...(r.relay.configured ? { delete_webhook: true } : {}) };
  const { out } = await hookedRpc([hook], "p", wasm, { scopes: SCOPES, body: body("memory_forget", { key: k }), common });
  assert.ok(seen.every((o) => o.delete_webhook === true), "every wasm call of the hooked path carries the flag");
  assert.equal(out.webhook.length, 1, JSON.stringify(out));
  r.relay.after(out); await r.settle();
  assert.equal(ep.calls.length, 1);
  assert.deepEqual(JSON.parse(ep.calls[0].body).notes, [{ kind: hit.kind, subject: hit.subject, key: hit.key }]);
});

test("the Worker log shows a delete's event being queued and sent (so a silent tail means no event was built)", async () => {
  const lines = [], real = console.log;
  console.log = (...a) => lines.push(a.join(" "));
  try {
    const ep = endpoint(), r = rig(ENV, ep);
    const k = r.rpc("memory_remember", { text: "x", subject: "asha" }).key;
    r.rpc("memory_forget", { key: k });
    await r.settle();
  } finally { console.log = real; }
  assert.ok(lines.some((l) => /1 event\(s\) to send/.test(l)), lines.join("|"));
  assert.ok(lines.some((l) => /sent event [0-9a-f]{32}/.test(l)), lines.join("|"));
});

test("{store} in the URL becomes the store's name; with the store unknown the event is kept, then sent once it is known", async () => {
  const ep = endpoint();
  const r = rig({ ...ENV, SMRITI_DELETE_WEBHOOK_URL: "https://gw.example/t/{store}/withdrawn/smriti" }, ep);
  const k1 = r.rpc("memory_remember", { text: "green tea", subject: "asha" }).key;
  r.rpc("memory_forget", { key: k1 });
  await r.settle();
  assert.equal(ep.calls.length, 0, "no store yet: nothing sent");
  assert.equal(outbox(r.obj).waiting, 1, "kept in the outbox");
  r.relay.setStore("home-2");
  const k2 = r.rpc("memory_remember", { text: "black coffee", subject: "asha" }).key;
  r.rpc("memory_forget", { key: k2 });
  await r.settle();
  assert.deepEqual(ep.calls.map((c) => c.url), ["https://gw.example/t/home-2/withdrawn/smriti"]);
  r.clock.t += 31000; r.obj.db.exec("update smr_webhook_outbox set next_ms = 0");
  r.rpc("memory_search", { query: "tea" }); await r.settle();
  assert.equal(ep.calls.length, 2, "the kept event goes on a later request");
  assert.equal(ep.calls[1].url, "https://gw.example/t/home-2/withdrawn/smriti");
  assert.equal(outbox(r.obj).waiting, 0);
});

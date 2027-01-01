// Author, label and origin, and `any_of` scopes, through the object's wasm and hooks.mjs. Synthetic notes only.
// Run: SMRITI_WASM=<smriti_cloud.wasm> node --test test/*.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { hooksOf, hookedRpc, narrow } from "../hooks.mjs";
import { makeObject } from "./object.mjs";

const SCOPES = "smriti:read smriti:write smriti:admin";
const body = (name, args) => JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } });
const reply = (out) => { assert.ok(out.body, JSON.stringify(out)); return JSON.parse(out.body).result; };
const rpc = (obj, name, args, extra = {}) => { const r = reply(obj.call({ scopes: SCOPES, body: body(name, args), brain: false, ...extra })); assert.equal(r.isError, false, JSON.stringify(r)); return r.structuredContent; };
const daily = { any_of: [{ labels: ["daily"] }] };
function seeded() {
  const obj = makeObject();
  rpc(obj, "memory_remember", { text: "The red kite is in the garage.", author: "ana", label: "daily" });
  rpc(obj, "memory_remember", { text: "The blue ledger is under the stairs, with the kite string.", author: "ben", label: "private", origin: "clinic" });
  return obj;
}
/// One stub hook that answers `/before` with `verdict`.
function hooks(verdict) {
  const binding = { async fetch(url, init) {
    const path = new URL(url).pathname, sent = JSON.parse(init.body);
    return new Response(JSON.stringify(path === "/before" ? verdict(sent) : path === "/after" ? { notes: sent.output.notes } : {}), { status: 200 });
  } };
  return hooksOf({ SMRITI_HOOKS: JSON.stringify([{ id: "h", binding: "H" }]), H: binding });
}
const through = (obj, verdict, name, args, extra = {}) => hookedRpc(hooks(verdict), "p", obj.call, { scopes: "smriti:read smriti:write", body: body(name, args), common: { brain: false }, ...extra });

test("marks are stored, returned and filtered by a call's scope", () => {
  const obj = seeded();
  const all = rpc(obj, "memory_export", {}).notes;
  assert.deepEqual([all[1].author, all[1].label, all[1].origin], ["ben", "private", "clinic"]);
  assert.deepEqual(rpc(obj, "memory_export", { scope: daily }).notes.map((n) => n.author), ["ana"]);
  assert.deepEqual(rpc(obj, "memory_search", { query: "kite", scope: daily }).hits.map((h) => h.label), ["daily"]);
});

test("a hook's any_of scope holds for search, export and what an answer sends the model, with the call's own scope", async () => {
  const obj = seeded();
  const allow = () => ({ verdict: "allow", scope: daily });
  let { out } = await through(obj, allow, "memory_search", { query: "kite" });
  assert.deepEqual(reply(out).structuredContent.hits.map((h) => h.author), ["ana"]);
  ({ out } = await through(obj, allow, "memory_export", {}));
  assert.equal(reply(out).structuredContent.count, 1);
  const sent = [];
  const chat = async (messages) => { sent.push(JSON.stringify(messages)); return JSON.stringify({ answer: "noted", cites: [1] }); };
  ({ out } = await through(obj, allow, "memory_answer", { question: "where is the kite" }, { answer: { question: "where is the kite" }, chat }));
  assert.equal(reply(out).isError, false);
  assert.ok(sent[0].includes("red kite") && !sent[0].includes("ledger"), sent[0]);
  sent.length = 0;
  const own = { any_of: [{ authors: ["ben"] }] };
  await through(obj, () => ({ verdict: "allow" }), "memory_answer", { question: "where is the kite", scope: own }, { answer: { question: "where is the kite", scope: own }, chat });
  assert.ok(sent[0].includes("ledger") && !sent[0].includes("red kite"), sent[0]);
  // Without hooks the shell passes the call's scope to the preparation.
  const prep = obj.call({ op: "answer_prepare", question: "where is the kite", scope: daily });
  assert.equal(prep.notes, 1, JSON.stringify(prep));
  ({ out } = await through(obj, () => ({ verdict: "allow", scope: { any_of: [{ author: "typo" }] } }), "memory_export", {}));
  assert.ok(out.err || reply(out).isError, "a rule that cannot be read shows nothing");
});

test("two narrowings keep both rules, and the reranker is asked under the hooks' scope", async () => {
  const both = narrow(daily, { any_of: [{ authors: ["ben"] }] });
  assert.deepEqual(both.and_any_of, [[{ authors: ["ben"] }]]);
  const obj = seeded();
  assert.equal(rpc(obj, "memory_export", { scope: both }).count, 0);
  const scored = [];
  await through(obj, () => ({ verdict: "allow", scope: daily }), "memory_search", { query: "kite" }, { rerank: async (scope) => scored.push(scope) });
  assert.deepEqual(scored.map((s) => s.any_of), [daily.any_of]);
});

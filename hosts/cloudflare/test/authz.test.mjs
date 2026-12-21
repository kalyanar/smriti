// Local test of the authorizer path (authz.mjs + the object's wasm), with a stub authorizer and synthetic notes. No Cloudflare account,
// no network: the wasm's storage imports are served by node:sqlite. Run: SMRITI_WASM=<smriti_cloud.wasm> node --test test/authz.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { readFileSync } from "node:fs";
import { authorizerOf, authorizedRpc } from "../authz.mjs";

const enc = new TextEncoder(), dec = new TextDecoder();
const wasmBytes = readFileSync(process.env.SMRITI_WASM);

/// The object's storage and wasm, as the Durable Object wires them, over node:sqlite.
function makeObject() {
  const db = new DatabaseSync(":memory:");
  let exp;
  const put = (bytes) => { const ptr = exp.mem_alloc(bytes.length); new Uint8Array(exp.memory.buffer, ptr, bytes.length).set(bytes); return (BigInt(ptr) << 32n) | BigInt(bytes.length); };
  const param = (p) => (p !== null && typeof p === "object" && typeof p.x === "string" ? Uint8Array.from(p.x.match(/../g) || [], (h) => parseInt(h, 16)) : p);
  const cell = (c) => (c instanceof Uint8Array ? { x: [...c].map((b) => b.toString(16).padStart(2, "0")).join("") } : c);
  const rows = (req) => { const st = db.prepare(req.q); st.setReturnArrays?.(true); return st.all(...req.p.map(param)); };
  const imports = {
    h_sql(ptr, len) {
      const req = JSON.parse(dec.decode(new Uint8Array(exp.memory.buffer, ptr, len)));
      let reply;
      try { reply = { rows: rows(req).map((r) => (Array.isArray(r) ? r : Object.values(r)).map(cell)) }; } catch (e) { reply = { err: String(e) }; }
      return put(enc.encode(JSON.stringify(reply)));
    },
    h_sql_blob(ptr, len) {
      const req = JSON.parse(dec.decode(new Uint8Array(exp.memory.buffer, ptr, len)));
      try { const r = rows(req); const c = r.length ? (Array.isArray(r[0]) ? r[0][0] : Object.values(r[0])[0]) : null; return c instanceof Uint8Array ? put(c) : -1n; } catch { return -2n; }
    },
    h_tx() {
      db.exec("SAVEPOINT tx");
      if (exp.tx_body() === 0) { db.exec("RELEASE tx"); return 0; }
      db.exec("ROLLBACK TO tx; RELEASE tx"); return 1;
    },
    h_now: () => Date.now(),
    h_random(ptr, len) { crypto.getRandomValues(new Uint8Array(exp.memory.buffer, ptr, len)); },
  };
  const instance = new WebAssembly.Instance(new WebAssembly.Module(wasmBytes), { env: imports });
  exp = instance.exports;
  const call = (obj) => {
    const bytes = enc.encode(JSON.stringify(obj));
    const ptr = exp.mem_alloc(bytes.length);
    new Uint8Array(exp.memory.buffer, ptr, bytes.length).set(bytes);
    const r = exp.call(ptr, bytes.length);
    const rp = Number(r >> 32n), rl = Number(r & 0xffffffffn);
    const text = dec.decode(new Uint8Array(exp.memory.buffer, rp, rl));
    exp.mem_free(rp, rl);
    return JSON.parse(text);
  };
  return { db, call };
}

const rpcBody = (name, args) => JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } });
const result = (out) => JSON.parse(out.body).result;

/// A stub authorizer behind the same interface as a service binding: records every request.
function stub({ scope = {}, deny = () => false, hide = () => false } = {}) {
  const log = [];
  const binding = { async fetch(url, init) {
    const path = new URL(url).pathname, body = JSON.parse(init.body);
    log.push({ path, body });
    const reply = (o, status = 200) => new Response(JSON.stringify(o), { status });
    if (path === "/scope") return reply(scope);
    if (path === "/check") return deny(body) ? reply({ decision: "deny", reason: "policy" }) : reply({ decision: "allow" });
    if (path === "/filter") return reply({ allow: body.targets.filter((t) => !hide(t)).map((t) => t.id) });
    if (path === "/settle") return reply({});
    return reply({}, 404);
  } };
  return { binding, log };
}

async function run(obj, az, name, args, extra = {}) {
  return authorizedRpc(az, "principal-1", obj.call, { scopes: "smriti:read smriti:write", body: rpcBody(name, args), common: { brain: false }, ...extra });
}
const plain = (obj, name, args) => JSON.parse(obj.call({ scopes: "smriti:read smriti:write smriti:admin", body: rpcBody(name, args), brain: false }).body).result.structuredContent;

test("the scope is applied before ranking and limit; out-of-scope notes never come back (search, item, export)", async () => {
  const obj = makeObject();
  const a = plain(obj, "memory_remember", { text: "ana tea order, one pot", subject: "ana" });
  const b = plain(obj, "memory_remember", { text: "ben tea tea tea tea order", subject: "ben" });
  const s = stub({ scope: { subjects: ["ana"] } });
  const az = authorizerOf({ SMRITI_AUTHORIZER: s.binding });
  let { out } = await run(obj, az, "memory_search", { query: "tea", limit: 1 });
  assert.equal(result(out).structuredContent.count, 1);
  assert.equal(result(out).structuredContent.hits[0].key, a.key);
  ({ out } = await run(obj, az, "memory_item", { key: b.key }));
  assert.equal(result(out).isError, true);
  ({ out } = await run(obj, az, "memory_export", {}));
  assert.equal(result(out).structuredContent.count, 1);
  // every allowed request was settled as an effect (the item read of a note outside the scope never reached its check)
  const settles = s.log.filter((l) => l.path === "/settle");
  assert.equal(settles.length, 2);
  assert.ok(settles.every((l) => l.body.effect === "effect"));
});

test("a deny blocks the write, and a denied request is never settled", async () => {
  const obj = makeObject();
  const s = stub({ deny: (b) => b.target.kind === "secret" });
  const az = authorizerOf({ SMRITI_AUTHORIZER: s.binding });
  const { out } = await run(obj, az, "memory_remember", { text: "classified", kind: "secret" });
  assert.equal(result(out).isError, true);
  assert.match(result(out).content[0].text, /Not allowed: policy/);
  assert.equal(plain(obj, "memory_export", {}).count, 0);
  assert.equal(s.log.filter((l) => l.path === "/settle").length, 0);
  const checks = s.log.filter((l) => l.path === "/check");
  assert.deepEqual(checks[0].body.target, { kind: "secret", subject: "me", id: "" });
});

test("a call that fails after its check is settled as no_effect", async () => {
  const obj = makeObject();
  const k = plain(obj, "memory_remember", { text: "temporary" }).key;
  plain(obj, "memory_forget", { key: k });
  const s = stub();
  const az = authorizerOf({ SMRITI_AUTHORIZER: s.binding });
  const { out } = await run(obj, az, "memory_update", { key: k, text: "again" });
  assert.equal(result(out).isError, true);
  const settles = s.log.filter((l) => l.path === "/settle");
  assert.equal(settles.length, 1);
  assert.equal(settles[0].body.effect, "no_effect");
});

test("memory_answer: the per-result filter decides which notes reach the model", async () => {
  const obj = makeObject();
  const a = plain(obj, "memory_remember", { text: "the tea order is one pot", subject: "ana" });
  plain(obj, "memory_remember", { text: "the tea order for everyone is ten pots", subject: "ben" });
  const s = stub({ hide: (t) => t.id === a.key });
  const az = authorizerOf({ SMRITI_AUTHORIZER: s.binding });
  let prompt = "";
  const chat = async (messages) => { prompt = JSON.stringify(messages); return JSON.stringify({ working: "w", answer: null, cites: [] }); };
  const { out } = await run(obj, az, "memory_answer", { question: "what is the tea order" }, { answer: { question: "what is the tea order" }, chat });
  assert.equal(result(out).isError, false);
  assert.ok(!prompt.includes("one pot"), prompt);
  assert.ok(prompt.includes("ten pots"), prompt);
  // and a scope keeps ben's note out as well
  const s2 = stub({ scope: { subjects: ["ana"] } });
  prompt = "";
  await run(obj, authorizerOf({ SMRITI_AUTHORIZER: s2.binding }), "memory_answer", { question: "what is the tea order" }, { answer: { question: "what is the tea order" }, chat });
  assert.ok(prompt.includes("one pot") && !prompt.includes("ten pots"), prompt);
});

test("an authorizer that cannot be reached denies (and refuses the connection)", async () => {
  const obj = makeObject();
  const down = authorizerOf({ SMRITI_AUTHORIZER: { fetch: async () => { throw new Error("down"); } } });
  await assert.rejects(run(obj, down, "memory_search", { query: "x" }), /down/);
  const s = stub();
  const flaky = authorizerOf({ SMRITI_AUTHORIZER: { fetch: async (u, i) => (new URL(u).pathname === "/check" ? new Response("no", { status: 500 }) : s.binding.fetch(u, i)) } });
  const { out } = await run(obj, flaky, "memory_remember", { text: "x" });
  assert.equal(result(out).isError, true);
  assert.equal(plain(obj, "memory_export", {}).count, 0);
});

test("with no authorizer configured there is none", () => {
  assert.equal(authorizerOf({}), null);
});

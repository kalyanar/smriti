// The model call hook in the Worker itself, with a toy rewrite (upper case out, lower case back) and a fake model endpoint.
// Run: SMRITI_WASM=<smriti_cloud.wasm> node --test test/*.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { register } from "node:module";
import { DatabaseSync } from "node:sqlite";

// The Worker's two Cloudflare imports and its wasm import, stood in for under node.
const stubs = `
export async function resolve(spec, context, next) {
  if (spec === "cloudflare:workers") return { url: "data:text/javascript,export class DurableObject{constructor(c,e){this.ctx=c;this.env=e}}", shortCircuit: true };
  if (spec === "@cloudflare/workers-oauth-provider") return { url: "data:text/javascript,export class OAuthAuthorizationServer{};export class OAuthResourceServer{};export class AuthorizationError extends Error{};export class CimdFetchError extends Error{}", shortCircuit: true };
  if (spec.endsWith("smriti.wasm")) return { url: "data:text/javascript,import {readFileSync} from 'node:fs'; export default new WebAssembly.Module(readFileSync(process.env.SMRITI_WASM))", shortCircuit: true };
  return next(spec, context);
}`;
register(`data:text/javascript,${encodeURIComponent(stubs)}`);
const { SmritiStore } = await import("../worker.mjs");
const { setModelHook } = await import("../model-hook.mjs");

function storage() {
  const db = new DatabaseSync(":memory:");
  return {
    sql: { exec(q, ...p) {
      const st = db.prepare(q);
      st.setReturnArrays(true);
      const rows = st.all(...p.map((v) => (v instanceof ArrayBuffer ? new Uint8Array(v) : v)))
        .map((r) => r.map((c) => (c instanceof Uint8Array ? c.slice().buffer : c)));
      const named = () => { const names = st.columns().map((c) => c.name); return rows.map((r) => Object.fromEntries(names.map((n, i) => [n, r[i]]))); };
      return { raw: () => rows, rowsWritten: 0, [Symbol.iterator]: () => named()[Symbol.iterator]() };
    } },
    transactionSync(f) { db.exec("SAVEPOINT tx"); try { f(); db.exec("RELEASE tx"); } catch (e) { db.exec("ROLLBACK TO tx; RELEASE tx"); throw e; } },
    async getAlarm() { return null; }, async setAlarm() {}, async deleteAlarm() {}, async deleteAll() {},
  };
}

const deep = (v) => (typeof v === "string" ? v.toUpperCase() : Array.isArray(v) ? v.map(deep) : v && typeof v === "object" ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, k === "role" ? x : deep(x)])) : v);

test("every model call of the Worker goes through the hook, and a failing hook sends nothing", async () => {
  const sent = [];
  globalThis.fetch = async (url, init) => {
    const body = JSON.parse(init.body);
    sent.push({ url: String(url), body });
    if (String(url).endsWith("/embeddings")) return Response.json({ data: [body.input].flat().map((_, index) => ({ index, embedding: [1, 0.5] })) });
    return Response.json({ choices: [{ message: { content: '{"ANSWER":"NOT IN MEMORY","FACTS":[]}' } }] });
  };
  const env = { SMRITI_EMBED_URL: "http://model", SMRITI_EMBED_MODEL: "toy", SMRITI_CHAT_URL: "http://model", SMRITI_CHAT_MODEL: "toy" };
  const roles = [], replies = [];
  setModelHook({
    beforeModel({ role, request, storage }) { assert.ok(storage.sql); roles.push(role); return { request: deep(request), context: "lower" }; },
    afterModel(reply, context) { assert.equal(context, "lower"); replies.push(reply.toLowerCase()); return reply.toLowerCase(); },
  });
  const store = new SmritiStore({ storage: storage(), waitUntil() {} }, env);
  const rpc = (name, args) => store.rpc("smriti:read smriti:write", JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } }));
  await rpc("memory_remember", { text: "the kiln is booked" });
  await rpc("memory_answer", { question: "when is the kiln booked" });
  for (let i = 0; i < 30; i++) await store.alarm(); // the brain's cycle, its extraction included
  assert.ok(sent.length >= 3 && roles.includes("chat") && roles.includes("embed"), JSON.stringify(roles));
  for (const { url, body } of sent) {
    const said = url.endsWith("/embeddings") ? [body.input].flat() : body.messages.map((m) => m.content);
    for (const s of said) assert.equal(s, s.toUpperCase(), url);
  }
  assert.ok(sent.some(({ body }) => body.messages?.some((m) => m.content.includes("MESSAGE "))), "the brain read the notes");
  assert.ok(replies.length >= 2 && replies.every((r) => r.includes('"answer":"not in memory"')), JSON.stringify(replies));

  setModelHook({ beforeModel() { throw new Error("no"); } });
  sent.length = 0;
  await rpc("memory_remember", { text: "swimming at seven" });
  await rpc("memory_answer", { question: "when is swimming" });
  for (let i = 0; i < 5; i++) await store.alarm();
  assert.deepEqual(sent, []);
  setModelHook(null);
});

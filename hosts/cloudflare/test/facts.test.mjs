// Facts read first on the object's wasm: fact vectors go through the same embed job as notes, and forgetting removes them.
// Run: SMRITI_WASM=<smriti_cloud.wasm> node --test test/*.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { makeObject } from "./object.mjs";

const SCOPES = "smriti:read smriti:write smriti:admin";
const TOKEN = "qzxvorpal7781";
const DIM = 64;
const VECTOR = Array(DIM).fill(0.5);

/// A scripted model: every message of a facts unit becomes one claim.
function reply(messages) {
  const facts = messages[1].content.split("Message ").slice(1).map((block) => {
    const said = block.slice(block.indexOf("\n") + 1).trim();
    return { msg: Number(block.split(" ")[0]), claim: `On record: ${said}`, kind: "fact", about: "me", quote: said };
  });
  return JSON.stringify(messages[0].content.includes('"facts"') ? { facts } : { verdicts: [] });
}

test("facts are embedded by the notes' job, read first, and forgotten with their vectors", () => {
  const obj = makeObject();
  const rpc = (name, args, extra = {}) => {
    const out = obj.call({ scopes: SCOPES, dim: DIM, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } }), ...extra });
    return JSON.parse(out.body).result.structuredContent;
  };
  const key = rpc("memory_remember", { text: `The kiln ${TOKEN} is booked for pottery.` }).key;
  rpc("memory_remember", { text: "Swimming starts at seven." });
  for (let i = 0; i < 100; i++) {
    const ask = obj.call({ op: "brain_ask", model: "stub" }).messages;
    if (ask) obj.call({ op: "brain_answer", model: "stub", reply: reply(ask) });
    else obj.call({ op: "brain_step", model: "stub" });
  }
  const todo = obj.call({ op: "missing", limit: 20, model: "toy", dim: DIM }).items;
  assert.equal(todo.filter(([id]) => id < 0).length, 2, JSON.stringify(todo));
  assert.equal(obj.call({ op: "put", dim: DIM, items: todo.map(([id]) => ({ id, model: "toy", vector: VECTOR })) }).stored, todo.length);
  const search = () => rpc("memory_search", { query: "when is the pottery kiln booked", read: "facts" }, { embed: { model: "toy", vector: VECTOR } }).hits;
  const hits = search();
  assert.ok(hits[0].fact && hits[0].text.includes("] On record: The kiln"), JSON.stringify(hits));
  const vectors = () => obj.db.prepare("SELECT tags FROM smr_fact_vec").all().reduce((n, r) => n + r.tags.filter((t) => t !== 0).length, 0);
  assert.equal(vectors(), 2);
  rpc("memory_forget", { key });
  assert.equal(vectors(), 1);
  assert.ok(search().every((h) => !h.text.includes(TOKEN)));
});

test("a chat request has no sampling setting of its own, and none at all for a model outside the open-weight families", () => {
  const obj = makeObject();
  const extras = (model) => obj.call({ op: "chat_extras", model }).extras;
  for (const model of ["claude-haiku-5-5", "a-model-not-in-any-list", ""]) {
    for (const key of ["temperature", "top_p", "top_k"]) assert.ok(!(key in extras(model)), `${model} ${key}`);
  }
  assert.equal(extras("@cf/google/gemma-4-26b-a4b-it").temperature, 0);
  // The Worker adds none itself: what it sends a model is what the shared table says.
  assert.ok(!/temperature\s*:|top_p|top_k/.test(readFileSync(new URL("../worker.mjs", import.meta.url), "utf8")));
});

test("the shell learns what a read would have reranked, and the scores it passes back set the order", () => {
  const obj = makeObject();
  const body = (name, args) => JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } });
  const rpc = (name, args, extra = {}) => JSON.parse(obj.call({ scopes: SCOPES, dim: DIM, body: body(name, args), ...extra }).body).result.structuredContent;
  rpc("memory_remember", { text: "The kiln is booked for pottery." });
  rpc("memory_remember", { text: "The kiln room smells of clay." });
  for (let i = 0; i < 100; i++) {
    const ask = obj.call({ op: "brain_ask", model: "stub" }).messages;
    if (ask) obj.call({ op: "brain_answer", model: "stub", reply: reply(ask) });
    else obj.call({ op: "brain_step", model: "stub" });
  }
  const call = { scopes: SCOPES, dim: DIM, body: body("memory_search", { query: "kiln", read: "facts" }) };
  const asked = obj.call({ op: "rerank_ask", ...call });
  assert.equal(asked.query, "kiln");
  assert.equal(asked.texts.length, 2, JSON.stringify(asked));
  const scores = (first) => asked.texts.map((t) => [t, t === first ? 1 : 0]);
  for (const first of asked.texts) assert.equal(rpc("memory_search", { query: "kiln", read: "facts" }, { rerank: scores(first) }).hits[0].text, first);
  const stored = () => obj.db.prepare("SELECT COUNT(*) AS n FROM smriti_mem_item").get().n;
  const before = stored();
  assert.deepEqual(obj.call({ op: "rerank_ask", scopes: SCOPES, dim: DIM, body: body("memory_remember", { text: "Not to be stored twice." }) }).texts, []);
  assert.equal(stored(), before, "only a read is run to ask");
});

test("a read that is run again for a model's reply reads the store once", async () => {
  const obj = makeObject();
  const body = (name, args) => JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } });
  const rpc = (name, args) => obj.call({ scopes: SCOPES, dim: DIM, body: body(name, args) });
  // Facts that differ in their words, not only in a number: near repeats are dropped when a read selects.
  const things = ["glaze", "clay", "wheel", "apron", "bucket", "shelf", "sponge", "ribbon", "trimming", "slip", "wedging", "stamp", "handle", "spout", "lid", "vase", "bowl", "mug", "plate", "jug"];
  for (const [i, t] of things.entries()) rpc("memory_remember", { text: `The kiln ${t} belongs to ${t} club in ${t} room.` });
  for (let i = 0; i < 400; i++) {
    const ask = obj.call({ op: "brain_ask", model: "stub" }).messages;
    if (ask) obj.call({ op: "brain_answer", model: "stub", reply: reply(ask) });
    else obj.call({ op: "brain_step", model: "stub" });
  }
  const counted = async (fn) => {
    const before = { ...obj.counts };
    const out = await obj.memo.during(async () => fn());
    return { out, statements: obj.counts.statements - before.statements, rows: obj.counts.rows - before.rows };
  };
  const call = { scopes: SCOPES, dim: DIM, body: body("memory_search", { query: "kiln", read: "facts" }) };
  const off = await counted(() => obj.call(call));
  let texts;
  const on = await counted(() => {
    texts = obj.call({ op: "rerank_ask", ...call }).texts;
    // the model call: the facts it was sent, in the reverse of their order
    return obj.call({ ...call, rerank: texts.map((t, i) => [t, i]) });
  });
  assert.ok(texts.length > 10, String(texts.length));
  assert.notEqual(on.out.body, off.out.body, "the scores set the order");
  assert.ok(off.rows > 0);
  assert.deepEqual([on.statements, on.rows], [off.statements, off.rows]);
  // A write between the two runs empties what was kept: the second run sees it.
  const late = await counted(() => {
    obj.call({ op: "rerank_ask", ...call });
    rpc("memory_remember", { text: "Kiln firing moved to Friday." });
    return obj.call(call);
  });
  assert.ok(late.out.body.includes("moved to Friday"));
  // memory_answer with a reranker and a chat model is three runs: still one read.
  const q = "who does the kiln glaze belong to";
  const ask = { scopes: SCOPES, dim: DIM, body: body("memory_answer", { question: q }) };
  const plain = await counted(() => { obj.call({ op: "answer_prepare", question: q, dim: DIM }); });
  const three = await counted(() => {
    const scored = obj.call({ op: "rerank_ask", ...ask }).texts.map((t, i) => [t, -i]);
    obj.call({ op: "answer_prepare", question: q, dim: DIM, rerank: scored });
    return obj.call({ ...ask, rerank: scored, chat: "Friday." });
  });
  console.log(`store reads, search: off ${off.statements}/${off.rows} rows, rerank ${on.statements}/${on.rows}; answer: prepare ${plain.statements}/${plain.rows}, three runs ${three.statements}/${three.rows}`);
});

test("search and export take since, until and time_of_day on the wasm, notes and facts alike", () => {
  const obj = makeObject();
  const rpc = (name, args) => JSON.parse(obj.call({ scopes: SCOPES, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } }) }).body).result;
  for (const [text, at] of [["Walk after lunch, afternoon was calm", "2026-09-10T15:30:00Z"], ["Walk in the afternoon was restless", "2026-10-20T16:00:00Z"],
    ["Walk at dawn, afternoon skipped", "2026-10-21T06:00:00Z"], ["Walk afternoon dated by day only", "2026-11-02"]]) rpc("memory_remember", { text, at });
  for (let i = 0; i < 100; i++) {
    const ask = obj.call({ op: "brain_ask", model: "stub" }).messages;
    if (ask) obj.call({ op: "brain_answer", model: "stub", reply: reply(ask) });
    else obj.call({ op: "brain_step", model: "stub" });
  }
  for (const read of ["notes", "facts"]) {
    // Distinct notes: a facts read with few facts also gives the text of the same notes.
    const n = (a) => new Set(rpc("memory_search", { query: "afternoon walk", limit: 10, read, ...a }).structuredContent.hits.map((h) => h.key)).size;
    assert.equal(n({}), 4, read);
    assert.equal(n({ since: "2026-10-01" }), 3, read);
    assert.equal(n({ since: "2026-10-01", until: "2026-11-02" }), 2, `${read}: until is exclusive`);
    assert.equal(n({ time_of_day: "15:00-17:00" }), 2, read);
    assert.equal(n({ since: "2026-10-01", time_of_day: "15:00-17:00" }), 1, read);
  }
  assert.equal(rpc("memory_search", { query: "walk", read: "facts", since: "2026-10-01" }).structuredContent.hits.filter((h) => h.fact).length, 3, "facts were read, and only the period's");
  assert.equal(rpc("memory_export", { since: "2026-10-01", until: "2026-10-21" }).structuredContent.count, 1);
  assert.equal(rpc("memory_search", { query: "walk", since: "last week" }).isError, true);
});

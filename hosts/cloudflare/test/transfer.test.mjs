// A whole store moved between two objects a page at a time, and the daily cap on extraction calls, through the wasm.
import test from "node:test";
import assert from "node:assert/strict";
import { makeObject } from "./object.mjs";

const rpc = (obj, name, args) => JSON.parse(obj.call({ scopes: "smriti:read smriti:write", body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } }) }).body).result.structuredContent;

test("a store moved page by page answers as before, and only into an empty store", () => {
  const a = makeObject(), b = makeObject();
  const { key } = rpc(a, "memory_remember", { text: "Maya plays the flute on Tuesdays." });
  rpc(a, "memory_update", { key, text: "Maya plays the flute on Fridays." });
  const lines = [];
  let at = { table: 0, offset: 0 };
  while (at) {
    const page = a.call({ op: "export_page", ...at });
    assert.ok(!page.err, page.err);
    lines.push(...page.lines);
    at = page.next;
  }
  rpc(b, "memory_search", { query: "flute" }); // makes the tables
  const put = b.call({ op: "import_page", lines });
  assert.ok(put.rows > 0, JSON.stringify(put));
  assert.deepEqual(rpc(b, "memory_search", { query: "flute" }), rpc(a, "memory_search", { query: "flute" }));
  assert.match(b.call({ op: "import_page", lines }).err, /empty store/);
});

test("over the daily cap no model unit is handed out and the cycle waits for the next day", () => {
  const obj = makeObject();
  rpc(obj, "memory_remember", { text: "The library card is blue." });
  let next = 0;
  for (let i = 0; i < 20 && next === 0; i++) {
    assert.deepEqual(obj.call({ op: "brain_asks", model: "stub", most: 6, cap: 0 }).asks, []);
    next = obj.call({ op: "brain_step", model: "stub", cap: 0 }).next;
  }
  assert.ok(next > Date.now() && next <= Date.now() + 86_400_000, String(next));
  assert.equal(obj.call({ op: "brain_state", cap: 0 }).job.deferred, true);
  obj.call({ op: "brain_step", model: "stub" }); // still waiting: the job is due tomorrow
  assert.ok(obj.call({ op: "brain_asks", model: "stub", most: 6 }).asks.length >= 1, "without a cap the unit is handed out");
});

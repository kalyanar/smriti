// Forgetting on the object's wasm over node:sqlite: no table keeps a word of a forgotten note. Synthetic notes only.
// Run: SMRITI_WASM=<smriti_cloud.wasm> node --test test/*.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { makeObject } from "./object.mjs";

const SCOPES = "smriti:read smriti:write smriti:admin";
const TOKEN = "qzxvorpal7781";

/// Every table.column that still holds `word`.
function holds(db, word) {
  const found = [];
  for (const { name } of db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").all()) {
    for (const row of db.prepare(`SELECT * FROM "${name}"`).all()) {
      for (const [col, v] of Object.entries(row)) {
        const text = v instanceof Uint8Array ? Buffer.from(v).toString("utf8") : typeof v === "string" ? v : "";
        if (text.toLowerCase().includes(word)) found.push(`${name}.${col}`);
      }
    }
  }
  return [...new Set(found)];
}

test("a forgotten note leaves no word in any table of the object", () => {
  const obj = makeObject();
  const rpc = (name, args) => {
    const out = obj.call({ scopes: SCOPES, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } }) });
    return { out, result: JSON.parse(out.body).result.structuredContent };
  };
  const step = () => { for (let i = 0; i < 40; i++) obj.call({ op: "brain_step" }); };
  const key = rpc("memory_remember", { text: `Lunch with Nirmala about the ${TOKEN} folder.` }).result.key;
  rpc("memory_remember", { text: "A walk with Nirmala on Sunday." });
  step();
  assert.ok(holds(obj.db, TOKEN).includes("smriti_mem_event.quote"), JSON.stringify(holds(obj.db, TOKEN)));
  const forgot = rpc("memory_forget", { key });
  assert.equal(forgot.out.forgot, true);
  assert.deepEqual(holds(obj.db, TOKEN), []);
  step();
  assert.deepEqual(holds(obj.db, TOKEN), []);
  assert.equal(rpc("memory_search", { query: "walk" }).result.count, 1);
});

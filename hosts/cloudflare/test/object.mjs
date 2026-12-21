// The Durable Object's storage and wasm as the Worker wires them, over node:sqlite (no Cloudflare account, no network).
// Run the tests with: SMRITI_WASM=<smriti_cloud.wasm> node --test test/*.test.mjs
import { DatabaseSync } from "node:sqlite";
import { readFileSync } from "node:fs";

const enc = new TextEncoder(), dec = new TextDecoder();
const wasmBytes = readFileSync(process.env.SMRITI_WASM);

export function makeObject() {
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


// The Durable Object's storage and wasm as the Worker wires them, over node:sqlite (no Cloudflare account, no network).
// Run the tests with: SMRITI_WASM=<smriti_cloud.wasm> node --test test/*.test.mjs
import { DatabaseSync } from "node:sqlite";
import { readFileSync } from "node:fs";
import { readMemo } from "../memo.mjs";

const enc = new TextEncoder(), dec = new TextDecoder();
const wasmBytes = readFileSync(process.env.SMRITI_WASM);

export function makeObject() {
  const db = new DatabaseSync(":memory:");
  let exp;
  const memo = readMemo();
  // What the store was asked: the statements that ran and the rows they gave.
  const counts = { statements: 0, rows: 0 };
  const put = (bytes) => { const ptr = exp.mem_alloc(bytes.length); new Uint8Array(exp.memory.buffer, ptr, bytes.length).set(bytes); return (BigInt(ptr) << 32n) | BigInt(bytes.length); };
  const param = (p) => (p !== null && typeof p === "object" && typeof p.x === "string" ? Uint8Array.from(p.x.match(/../g) || [], (h) => parseInt(h, 16)) : p);
  const cell = (c) => (c instanceof Uint8Array ? { x: [...c].map((b) => b.toString(16).padStart(2, "0")).join("") } : c);
  const rows = (req) => { const st = db.prepare(req.q); st.setReturnArrays?.(true); const all = st.all(...req.p.map(param)); counts.statements++; counts.rows += all.length; return all; };
  const imports = {
    h_sql(ptr, len) {
      const asked = dec.decode(new Uint8Array(exp.memory.buffer, ptr, len));
      const req = JSON.parse(asked);
      return put(memo.sql(asked, req.q, () => {
        let reply;
        try { reply = { rows: rows(req).map((r) => (Array.isArray(r) ? r : Object.values(r)).map(cell)) }; } catch (e) { reply = { err: String(e) }; }
        const value = enc.encode(JSON.stringify(reply));
        return { value, size: value.length, failed: reply.err !== undefined };
      }));
    },
    h_sql_blob(ptr, len) {
      const asked = dec.decode(new Uint8Array(exp.memory.buffer, ptr, len));
      const req = JSON.parse(asked);
      const blob = memo.sql(`blob ${asked}`, req.q, () => {
        try { const r = rows(req); const c = r.length ? (Array.isArray(r[0]) ? r[0][0] : Object.values(r[0])[0]) : null; const value = c instanceof Uint8Array ? c.slice() : -1n; return { value, size: value.length ?? 0 }; } catch { return { value: -2n, failed: true }; }
      });
      return typeof blob === "bigint" ? blob : put(blob);
    },
    h_tx() {
      db.exec("SAVEPOINT tx");
      if (exp.tx_body() === 0) { db.exec("RELEASE tx"); return 0; }
      db.exec("ROLLBACK TO tx; RELEASE tx"); memo.clear(); return 1;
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
  return { db, call, memo, counts };
}


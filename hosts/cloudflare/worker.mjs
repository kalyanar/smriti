// Smriti on your own Cloudflare account (docs/SPEC-DEPLOY.md). One Worker and, per person, one SQLite Durable Object that
// runs smriti-mcp (the same tools as `smriti serve`) as wasm. Sign-in is OAuth 2.1 from @cloudflare/workers-oauth-provider;
// this file only decides who may approve (the person who set SMRITI_OWNER_SECRET) and what an approval makes (scopes).
// Nothing here runs on a timer: no cron, no alarm. An idle store wakes nothing.
import { DurableObject } from "cloudflare:workers";
import { OAuthAuthorizationServer, OAuthResourceServer, AuthorizationError, CimdFetchError } from "@cloudflare/workers-oauth-provider";
import wasmModule from "./smriti.wasm";
import { hooksOf, hookedRpc } from "./hooks.mjs";
import { makeRelay } from "./webhook.mjs";
import { readMemo } from "./memo.mjs";
import { storeOf, STORE_HEADER } from "./stores.mjs";
import { modelCall } from "./model-hook.mjs";

const SCOPES = ["smriti:read", "smriti:write", "smriti:admin"];
const DAY_S = 86400;
const OWNER = "owner"; // one person per deployment; the object's name
/// Model units one alarm sends together.
const BRAIN_PARALLEL = 6;
const enc = new TextEncoder();
const dec = new TextDecoder();
const CSP = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";
const html = (body, status = 200, headers = {}) => new Response(body, { status, headers: { "content-type": "text/html; charset=utf-8",
  "cache-control": "no-store", "content-security-policy": CSP, "x-content-type-options": "nosniff", "referrer-policy": "no-referrer", ...headers } });
const json = (value, status = 200, headers = {}) => Response.json(value, { status, headers: { "cache-control": "no-store", ...headers } });
const escape = (v) => String(v).replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

// ---- model roles (docs/SPEC-DEPLOY.md 4) --------------------------------------------------------------------------------
/// The embedding role: an OpenAI-compatible endpoint (SMRITI_EMBED_URL, SMRITI_EMBED_MODEL, secret SMRITI_EMBED_KEY), else
/// a Workers AI binding (`AI`) with SMRITI_EMBED_MODEL, else off. Returns null when off or when the model fails, so a
/// note is still stored and found by keyword.
/// Cost levers, all optional vars (defaults keep today's behaviour): SMRITI_EMBED_DIMS (16 to 1024, the vector width kept; changing it
/// re-embeds every note), SMRITI_EMBED_BATCH (1 to 100 texts per embeddings request, default 32), SMRITI_QUERY_CACHE (recent query
/// embeddings kept, default 256, 0 = off), SMRITI_EMBED_API_DIMS=1 (also ask an OpenAI-compatible endpoint for that width), and the read
/// keys SMRITI_SEARCH_MODE, SMRITI_ANSWER_MODE, SMRITI_SNIPPET_CHARS, SMRITI_SEARCH_LIMIT, SMRITI_PROMPT_STABLE (passed to the wasm).
const intVar = (v, lo, hi, dflt) => { const n = Number(v); return v !== undefined && v !== "" && Number.isInteger(n) && n >= lo && n <= hi ? n : dflt; };
const dimsCap = (env) => intVar(env.SMRITI_EMBED_DIMS, 16, 1024, 1024);
const batchSize = (env) => intVar(env.SMRITI_EMBED_BATCH, 1, 100, 32);
const READ_KEYS = ["SMRITI_SEARCH_MODE", "SMRITI_ANSWER_MODE", "SMRITI_SNIPPET_CHARS", "SMRITI_SEARCH_LIMIT", "SMRITI_PROMPT_STABLE", "SMRITI_IMPORT_UNIT", "SMRITI_IMPORT_WINDOW", "SMRITI_IMPORT_OVERLAP", "SMRITI_IMPORT_GAP_MIN", "SMRITI_FUSION_KEYWORD", "SMRITI_FUSION_VECTOR", "SMRITI_FUSION_RRF_C", "SMRITI_KEYWORD_MODE", "SMRITI_KEYWORD_STOP", "SMRITI_READ", "SMRITI_FACT_BUDGET", "SMRITI_FACT_SHARE", "SMRITI_LIST_SHARE", "SMRITI_ALIKE_COSINE", "SMRITI_ALIKE_WORDS", "SMRITI_RERANK_TOP", "SMRITI_CONTEXT_ROUNDS", "SMRITI_CONTEXT_CHARS", "SMRITI_CONTEXT_BUDGET", "SMRITI_INDEX_UNIT", "SMRITI_TIME_QUERY", "SMRITI_DEDUPE", "SMRITI_SESSION_MAX", "SMRITI_READ_MODE"];
const readVars = (env) => { const r = {}; for (const k of READ_KEYS) if (env[k] !== undefined && env[k] !== "") r[k] = String(env[k]); return Object.keys(r).length ? r : undefined; };
/// An LRU of query embeddings (kept while the isolate is awake), keyed by the normalized query, the model and the stored width.
const queryCache = new Map();
const queryKey = (model, dims, text) => `${text.trim().split(/\s+/).join(" ").toLowerCase()}\u0001${model}\u0001${dims}`;
async function embedText(env, text, isQuery = false, at = {}) {
  const model = env.SMRITI_EMBED_MODEL;
  if (!model) return null;
  const max = intVar(env.SMRITI_QUERY_CACHE, 0, 100000, 256);
  const ck = queryKey(model, dimsCap(env), text);
  if (isQuery && max > 0 && queryCache.has(ck)) {
    const hit = queryCache.get(ck);
    queryCache.delete(ck); queryCache.set(ck, hit); // most recently used last
    console.log(`query embedding cache hit saved_calls=1 saved_chars=${text.length}`);
    return hit;
  }
  const got = await embedCall(env, model, text, at);
  if (got && isQuery && max > 0) {
    queryCache.delete(ck);
    while (queryCache.size >= max) queryCache.delete(queryCache.keys().next().value);
    queryCache.set(ck, got);
  }
  return got;
}
/// Many texts embedded `SMRITI_EMBED_BATCH` to a request (an OpenAI-compatible `input` list, or the binding's `text` list): `{model, vectors}` in the
/// order of `texts`, or null when the model fails or answers with the wrong number of vectors.
async function embedMany(env, asked, at = {}) {
  const model = env.SMRITI_EMBED_MODEL;
  if (!model || !asked.length) return null;
  const per = batchSize(env);
  try {
    return await modelCall(env, at, "embed", asked, async (texts) => {
    const vectors = [];
    let calls = 0;
    for (let at = 0; at < texts.length; at += per) {
      const part = texts.slice(at, at + per);
      calls++;
      let got;
      if (env.SMRITI_EMBED_URL) {
        const body = { model, input: part, ...(env.SMRITI_EMBED_API_DIMS === "1" && dimsCap(env) < 1024 ? { dimensions: dimsCap(env) } : {}) };
        const r = await fetch(`${env.SMRITI_EMBED_URL.replace(/\/$/, "")}/embeddings`, { method: "POST", signal: AbortSignal.timeout(30000),
          headers: { "content-type": "application/json", ...(env.SMRITI_EMBED_KEY ? { authorization: `Bearer ${env.SMRITI_EMBED_KEY}` } : {}) },
          body: JSON.stringify(body) });
        if (!r.ok) throw new Error(`embeddings ${r.status}`);
        const data = (await r.json()).data ?? [];
        got = [...data].sort((a, b) => (a.index ?? 0) - (b.index ?? 0)).map((d) => d.embedding);
      } else if (env.AI) {
        got = (await env.AI.run(model, { text: part })).data;
      } else return null;
      if (!Array.isArray(got) || got.length !== part.length || !got.every((v) => Array.isArray(v) && v.length)) return null;
      vectors.push(...got);
    }
    if (texts.length > 1) console.log(`embed batch texts=${texts.length} requests=${calls} saved_calls=${texts.length - calls} batch_size=${per}`);
    return { model, vectors };
    });
  } catch (e) {
    console.log(`embed failed: ${e?.message || e}`);
    return null;
  }
}
async function embedCall(env, model, asked, at) {
  try {
    return await modelCall(env, at, "embed", [asked], async ([text]) => {
    let vector;
    if (env.SMRITI_EMBED_URL) {
      const r = await fetch(`${env.SMRITI_EMBED_URL.replace(/\/$/, "")}/embeddings`, { method: "POST", signal: AbortSignal.timeout(15000),
        headers: { "content-type": "application/json", ...(env.SMRITI_EMBED_KEY ? { authorization: `Bearer ${env.SMRITI_EMBED_KEY}` } : {}) },
        body: JSON.stringify({ model, input: text, ...(env.SMRITI_EMBED_API_DIMS === "1" && dimsCap(env) < 1024 ? { dimensions: dimsCap(env) } : {}) }) });
      if (!r.ok) throw new Error(`embeddings ${r.status}`);
      vector = (await r.json()).data?.[0]?.embedding;
    } else if (env.AI) {
      vector = (await env.AI.run(model, { text: [text] })).data?.[0];
    } else return null;
    return Array.isArray(vector) && vector.length ? { model, vector } : null;
    });
  } catch (e) {
    console.log(`embed failed: ${e?.message || e}`);
    return null;
  }
}
// SMRITI_RERANK (on, or workers-ai): the best facts of a read are reordered by a cross-encoder on the AI binding; without the
// binding, or when the call fails or is slow, they are read in the order selected.
const reranks = (env) => Boolean(env.AI) && ["on", "workers-ai"].includes(String(env.SMRITI_RERANK || "").toLowerCase());
async function rerankScores(env, asked, candidates, at = {}) {
  let timer;
  try {
    return await modelCall(env, at, "rerank", { query: asked, texts: candidates }, async ({ query, texts }) => {
    const late = new Promise((_, no) => { timer = setTimeout(() => no(new Error("timed out")), 5000); });
    const r = await Promise.race([env.AI.run(env.SMRITI_RERANK_MODEL || "@cf/baai/bge-reranker-base", { query, contexts: texts.map((text) => ({ text })) }), late]);
    // scored by position, so the texts named are the ones the wasm asked about, whatever was sent
    const scored = (r?.response ?? []).filter((x) => candidates[x.id] !== undefined && Number.isFinite(x.score)).map((x) => [candidates[x.id], x.score]);
    return scored.length ? scored : null;
    });
  } catch (e) {
    console.log(`rerank failed: ${e?.message || e}`);
    return null;
  } finally { clearTimeout(timer); }
}
// A question may end "(Today is 2023/05/22 ...)": that aside names the day, it is not part of the search (mirrors answer::split_today in the wasm).
function withoutToday(q) {
  const t = q.trimEnd(), i = t.lastIndexOf("(Today is ");
  if (i < 0 || !t.endsWith(")")) return q;
  const m = /^(\d{4})[-\/](\d{2})[-\/](\d{2})/.exec(t.slice(i + 10, -1));
  if (!m) return q;
  const [y, mo, d] = [Number(m[1]), Number(m[2]), Number(m[3])];
  const ok = mo >= 1 && mo <= 12 && d >= 1 && new Date(Date.UTC(y, mo - 1, d)).getUTCDate() === d;
  const head = t.slice(0, i).trimEnd();
  return ok && head ? head : q;
}
/// The text of a tool call that needs a vector (a query, or a note), if this call is one.
function textToEmbed(body) {
  let m;
  try { m = JSON.parse(body); } catch { return null; }
  if (m?.method !== "tools/call") return null;
  const a = m.params?.arguments, name = m.params?.name;
  if (name === "memory_remember" && Array.isArray(a?.notes)) {
    const texts = a.notes.map((n) => (typeof n?.text === "string" ? n.text.slice(0, 8000) : ""));
    return texts.length && texts.every((t) => t.trim()) ? { texts, query: false, answer: false } : null;
  }
  const t = name === "memory_search" ? a?.query : name === "memory_answer" ? a?.question : name === "memory_remember" || name === "memory_update" ? a?.text : null;
  return typeof t === "string" && t.trim() ? { scope: a?.scope, text: name === "memory_answer" || name === "memory_search" ? withoutToday(t.slice(0, 8000)) : t.slice(0, 8000), question: t.slice(0, 8000), query: name === "memory_search" || name === "memory_answer", answer: name === "memory_answer" } : null;
}

/// The settings of a chat role. "chat" is SMRITI_CHAT_*. "brain" is SMRITI_BRAIN_URL / _MODEL / _KEY (the model that reads notes into
/// facts, takes and contradictions): what it does not set it takes from the chat role, except that its own URL brings its own key and
/// model (a key for one endpoint is never sent to another), so the brain can run on a cheap model and answers on a better one, or the
/// reverse. SMRITI_BRAIN itself is only the on/off switch.
function chatRole(env, role = "chat") {
  if (role !== "brain") return { url: env.SMRITI_CHAT_URL, key: env.SMRITI_CHAT_KEY, model: env.SMRITI_CHAT_MODEL };
  const url = env.SMRITI_BRAIN_URL || undefined;
  if (url) return { url, key: env.SMRITI_BRAIN_KEY || undefined, model: env.SMRITI_BRAIN_MODEL || undefined };
  return { url: env.SMRITI_CHAT_URL, key: env.SMRITI_CHAT_KEY, model: env.SMRITI_BRAIN_MODEL || env.SMRITI_CHAT_MODEL };
}

/// The chat role: an OpenAI-compatible endpoint (SMRITI_CHAT_URL, SMRITI_CHAT_MODEL, secret SMRITI_CHAT_KEY), else a Workers
/// AI binding (`AI`) with SMRITI_CHAT_MODEL, else off (undefined). `role` "brain" reads the brain's settings (see chatRole).
const refusedFields = new Map(); // endpoint and model -> request fields it refused
const REFUSABLE = ["temperature", "response_format", "reasoning_effort", "chat_template_kwargs"];
async function chatText(env, messages, maxTokens = 400, extras = {}, role = "chat", at = {}) {
  if (!chatRole(env, role).model) return undefined;
  try {
    return await modelCall(env, at, "chat", messages, (sent) => sendChat(env, sent, maxTokens, extras, role));
  } catch (e) {
    console.log(`chat failed: ${e?.message || e}`);
    return "";
  }
}
async function sendChat(env, messages, maxTokens, extras, role) {
  const { url, key, model } = chatRole(env, role);
  try {
    if (url) {
      // Some OpenAI-compatible providers refuse a field (temperature, or one of the "no thinking" extras) with a 400 that names it:
      // retry without that field, and remember it for this endpoint and model, so the failed call happens once per isolate.
      const memo = `${url}\u0001${model}`;
      const dropped = (refusedFields.get(memo) ?? new Set());
      for (;;) {
        const body = { model, messages, stream: false, max_tokens: maxTokens, ...extras };
        for (const f of dropped) delete body[f];
        const r = await fetch(`${url.replace(/\/$/, "")}/chat/completions`, { method: "POST", signal: AbortSignal.timeout(60000),
          headers: { "content-type": "application/json", ...(key ? { authorization: `Bearer ${key}` } : {}) }, body: JSON.stringify(body) });
        if (r.status === 400) {
          const said = (await r.text()).toLowerCase();
          const f = REFUSABLE.find((k) => k in body && said.includes(k));
          if (f) { dropped.add(f); refusedFields.set(memo, dropped); console.log(`chat: endpoint refused ${f}; retrying without it`); continue; }
        }
        if (!r.ok) throw new Error(`chat ${r.status}`);
        return (await r.json()).choices?.[0]?.message?.content ?? "";
      }
    }
    if (env.AI) { // Workers AI answers `{response}` or, for newer models, an OpenAI-style `{choices}`
      const opts = { messages, max_tokens: maxTokens, ...extras }; // extras: the shared fields for this model ("no thinking", temperature)
      let r;
      try { r = await env.AI.run(model, { ...opts, response_format: { type: "json_object" } }); } // JSON mode where the model has it
      catch (e) { console.log(`chat: json mode refused (${e?.message || e}); plain`); r = await env.AI.run(model, opts); }
      const u = r?.usage; // tokens only, never text: the proof reads them from the log
      if (u) console.log(`chat usage: in ${u.prompt_tokens} out ${u.completion_tokens} reasoning ${u.completion_tokens_details?.reasoning_tokens ?? "n/a"}`);
      const t = r?.response ?? r?.choices?.[0]?.message?.content ?? "";
      return typeof t === "string" ? t : JSON.stringify(t); // JSON mode may hand back the object itself
    }
    return undefined;
  } catch (e) {
    console.log(`chat failed: ${e?.message || e}`);
    return "";
  }
}

// ---- the person's store: wasm over this object's SQLite ---------------------------------------------------------------
/// SMRITI_DAILY_EXTRACTIONS: the most brain model calls a store makes per UTC day. Unset: no cap.
const capVars = (env) => { const n = intVar(env.SMRITI_DAILY_EXTRACTIONS, 0, 1000000000, null); return n === null ? {} : { cap: n }; };

class RollBack extends Error {}
export class SmritiStore extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.memo = readMemo();
    this.instance = new WebAssembly.Instance(wasmModule, { env: this.imports() });
    this.exports = this.instance.exports;
    // The delete notification (webhook.mjs): off unless SMRITI_DELETE_WEBHOOK_URL is set.
    this.relay = makeRelay({ env, wasm: (o) => this.#wasm(o), waitUntil: (p) => ctx.waitUntil(p) });
  }
  put(bytes) {
    const ptr = this.exports.mem_alloc(bytes.length);
    new Uint8Array(this.exports.memory.buffer, ptr, bytes.length).set(bytes);
    return (BigInt(ptr) << 32n) | BigInt(bytes.length);
  }
  imports() {
    const self = this;
    const param = (p) => (p !== null && typeof p === "object" && typeof p.x === "string" ? Uint8Array.from(p.x.match(/../g) || [], (h) => parseInt(h, 16)).buffer : p);
    const cell = (c) => (c instanceof ArrayBuffer ? { x: [...new Uint8Array(c)].map((b) => b.toString(16).padStart(2, "0")).join("") } : c);
    return {
      h_sql(ptr, len) {
        const asked = dec.decode(new Uint8Array(self.exports.memory.buffer, ptr, len));
        const request = JSON.parse(asked);
        return self.put(self.memo.sql(asked, request.q, () => {
          let reply, written = 0;
          try {
            const cursor = self.ctx.storage.sql.exec(request.q, ...request.p.map(param));
            reply = { rows: [...cursor.raw()].map((row) => row.map(cell)) };
            written = cursor.rowsWritten;
          } catch (e) {
            reply = { err: String(e) };
          }
          const value = enc.encode(JSON.stringify(reply));
          return { value, size: value.length, written, failed: reply.err !== undefined };
        }));
      },
      // One BLOB as raw bytes (the first column of the first row); -1: none or not a BLOB, -2: the store threw.
      h_sql_blob(ptr, len) {
        const asked = dec.decode(new Uint8Array(self.exports.memory.buffer, ptr, len));
        const request = JSON.parse(asked);
        const blob = self.memo.sql(`blob ${asked}`, request.q, () => {
          try {
            const rows = [...self.ctx.storage.sql.exec(request.q, ...request.p.map(param)).raw()];
            const cell = rows.length ? rows[0][0] : null;
            const value = cell instanceof ArrayBuffer ? new Uint8Array(cell) : -1n;
            return { value, size: value.length ?? 0 };
          } catch (e) {
            console.log(`blob read failed: ${e}`);
            return { value: -2n, failed: true };
          }
        });
        return typeof blob === "bigint" ? blob : self.put(blob);
      },
      h_tx() {
        try {
          self.ctx.storage.transactionSync(() => { if (self.exports.tx_body() !== 0) throw new RollBack(); });
          return 0;
        } catch (e) {
          self.memo.clear(); // what was read inside is not what is stored
          if (e instanceof RollBack) return 1;
          throw e;
        }
      },
      h_now: () => Date.now(),
      h_random(ptr, len) { crypto.getRandomValues(new Uint8Array(self.exports.memory.buffer, ptr, len)); },
    };
  }
  /// One MCP message (or batch) for a caller with `scopes`. Returns the reply text, null for a notification, and, for
  /// an erase, destroys the object's whole storage afterwards.
  async rpc(scopes, body, principal = "unknown", client = "", store = "owner") {
    this.relay.setStore(store);
    this.relay.before(); // sends what an earlier failure left in the outbox, once its time has come
    const want = textToEmbed(body);
    // A search or an answer may be run more than once (memo.mjs): storage is read once.
    return want?.query ? this.memo.during(() => this.#rpc(scopes, body, principal, want, client, store)) : this.#rpc(scopes, body, principal, want, client, store);
  }
  async #rpc(scopes, body, principal, want, client, store) {
    const e0 = performance.now();
    const embed = want ? (want.texts ? await embedMany(this.env, want.texts, this.#at()) : await embedText(this.env, want.text, want.query, this.#at())) : null;
    let embedMs = performance.now() - e0;
    const floor = Number(this.env.SMRITI_EMBED_FLOOR);
    const common = { ...(this.env.SMRITI_BRAIN === "off" ? { brain: false } : {}), ...(embed ? { embed, dim: Math.min((embed.vector ?? embed.vectors[0]).length, dimsCap(this.env)) } : {}), ...(readVars(this.env) ? { read: readVars(this.env) } : {}), ...(Number.isFinite(floor) && this.env.SMRITI_EMBED_FLOOR ? { floor } : {}), ...(this.relay.configured ? { delete_webhook: true } : {}), ...(this.env.SMRITI_FACT_SUBJECTS === "all" ? { all_subjects: true } : {}), ...(this.env.SMRITI_LABEL_ORDER ? { label_order: this.env.SMRITI_LABEL_ORDER } : {}) };
    let chat;
    // The wasm says what would be scored, the model scores it, the call is then run with the scores. Under hooks this waits for
    // their answer: only what is inside the scope they gave is sent to the model.
    const rerank = reranks(this.env) && want?.query ? async (scope) => {
      const ask = await this.#wasm({ op: "rerank_ask", scopes, body, ...common, ...(scope ? { scope } : {}) });
      const r0 = performance.now();
      const scored = ask.texts?.length > 1 ? await rerankScores(this.env, ask.query, ask.texts, this.#at()) : null;
      embedMs += performance.now() - r0;
      if (scored) common.rerank = scored;
    } : undefined;
    const hooks = hooksOf(this.env, store);
    if (hooks.length) { // hooks are configured: ask them first (hooks.mjs), then run the call with their answers
      const ask = want?.answer ? { question: want.question, scope: want.scope } : undefined;
      const c0 = performance.now();
      const { out, chat: text } = await hookedRpc(hooks, principal, (o) => this.#wasm(o), { scopes, body, common, answer: ask, client, rerank,
        chat: async (messages) => { let t = await chatText(this.env, messages, 1200, this.#extras(), "chat", this.#at());
          if (t !== undefined && !this.#wasm({ op: "answer_ok", reply: t }).ok) t = await chatText(this.env, messages, 1200, this.#extras(), "chat", this.#at());
          return t; } });
      if (text !== undefined) embedMs += performance.now() - c0;
      return await this.#finish(out, embed, embedMs);
    }
    await rerank?.();
    if (want?.answer) { // retrieval first (the wasm), then the model call (async, here), then the check (the wasm again)
      const prep = await this.#wasm({ op: "answer_prepare", question: want.question, ...(want.scope ? { scope: want.scope } : {}), ...common });
      if (!prep.err && prep.notes > 0) { const c0 = performance.now(); chat = await chatText(this.env, prep.messages, 1200, this.#extras(), "chat", this.#at());
        if (chat !== undefined && !this.#wasm({ op: "answer_ok", reply: chat }).ok) { console.log(`chat: reply of ${chat.length} chars not in the expected form, retrying once`); chat = await chatText(this.env, prep.messages, 1200, this.#extras(), "chat", this.#at()); }
        if (this.env.SMRITI_TEST_OPS === "1") console.log(`answer-test: today=${JSON.stringify(/Today is [^.]*\./.exec(JSON.stringify(prep.messages))?.[0] ?? null)} reply=${JSON.stringify(chat)}`); // proofs only: never in a real run
        embedMs += performance.now() - c0; }
    }
    const out = await this.#wasm({ scopes, body, ...common, ...(chat !== undefined ? { chat } : {}) });
    return await this.#finish(out, embed, embedMs);
  }
  async #finish(out, embed, embedMs) {
    if (out.err) throw new Error(out.err);
    this.relay.after(out); // the delete notification, in the background: the call never waits for it
    if (out.forgot || out.erased) queryCache.clear(); // a cached question may repeat a forgotten note's words
    if (out.erased) { this.memo.clear(); await this.ctx.storage.deleteAll(); await this.ctx.storage.deleteAlarm(); }
    // Work is queued only when a model is set and a note was stored without its vector: the alarm exists only then.
    else {
      if (out.backfill || (out.wrote && this.env.SMRITI_EMBED_MODEL && !embed)) await this.#arm(2000);
      if (out.brain) await this.#arm(1000); // a note was ingested: the cycle is queued; with the queue empty there is no alarm
    }
    return { body: out.body, embedMs };
  }
  /// Maintenance (the owner secret, /v1/admin/export-store and import-store): one page of a whole-store move.
  async move(op, request) {
    const out = await this.#wasm({ ...request, op });
    if (out.err) return { error: out.err };
    if (op === "import_page") {
      this.memo.clear(); queryCache.clear();
      await this.#arm(2000); // vectors of another model are embedded again; a queued cycle goes on
    }
    return out;
  }
  /// Maintenance (the owner secret, /v1/admin/erase-store): the whole store goes (as `memory_erase` does).
  async wipe(store = "") {
    this.relay.setStore(store);
    if (this.relay.configured) { // the notes about to go are reported like an erase's; a failure here never stops the wipe
      try { this.relay.after(await this.#wasm({ op: "webhook_wipe_events" })); } catch (e) { console.log(`delete webhook: wipe not reported: ${e?.message || e}`); }
    }
    this.memo.clear(); queryCache.clear();
    await this.ctx.storage.deleteAll(); await this.ctx.storage.deleteAlarm();
    // The wasm remembers that the tables are made: a fresh instance makes them again for the next call.
    this.instance = new WebAssembly.Instance(wasmModule, { env: this.imports() });
    this.exports = this.instance.exports;
    return { erased: true };
  }
  /// Proofs only (reached only through the SMRITI_TEST_OPS route): runs statements on the object's store, then has the wasm make its tables
  /// again, as the next activation does, so a store seeded in an older form is upgraded.
  testSql(text) {
    try {
      const list = JSON.parse(text).statements;
      if (!Array.isArray(list)) return new Response('{"error":"statements required"}', { status: 400 });
      this.memo.clear();
      for (const q of list) this.ctx.storage.sql.exec(String(q));
      const r = this.#wasm({ op: "recreate" });
      if (r.err) return new Response(JSON.stringify({ error: r.err }), { status: 400 });
      return new Response('{"ok":true}');
    } catch (e) {
      return new Response(JSON.stringify({ error: String(e) }), { status: 400 });
    }
  }
  /// What a model call hook (model-hook.mjs) is told about the store a call belongs to.
  #at() { return { storage: this.ctx.storage }; }
  #extras(role = "chat") { return this.#wasm({ op: "chat_extras", model: chatRole(this.env, role).model || "" }).extras ?? {}; }
  #wasm(obj) { return this.#call(this.put(enc.encode(JSON.stringify(obj)))); }
  async #arm(ms) {
    // Proof only (SMRITI_SIM_PROD_ALARM, set by parity.sh): the deployed host reports the running alarm from getAlarm() inside the
    // handler, so a re-arm that checks first is skipped there. The local workerd does not, which hid that bug; this makes it show.
    if (this.env.SMRITI_SIM_PROD_ALARM && this.inAlarm) return;
    // An alarm set far ahead (a store held back by its daily cap waits for the next day) does not delay new work.
    const set = await this.ctx.storage.getAlarm();
    if (set === null || (this.env.SMRITI_DAILY_EXTRACTIONS && set > Date.now() + ms + 600000)) await this.ctx.storage.setAlarm(Date.now() + ms);
  }
  /// The backfill job: embeds up to 20 notes that lack a vector, then sets itself again only if work remains. With
  /// nothing queued there is no alarm, so an idle store is never woken.
  async alarm() {
    this.inAlarm = true;
    try { await this.#alarm(); } finally { this.inAlarm = false; }
  }
  async #alarm() {
    let next = null;
    if (this.env.SMRITI_BRAIN !== "off") {
      const model = chatRole(this.env, "brain").model || undefined;
      let r = { next: null };
      // Up to BRAIN_PARALLEL units of one phase go to the model together (a unit is one batch of messages; the replies are applied
      // in order, each to the unit that is next at that point), so a long import is not one model call after another.
      const asks = model ? await this.#wasm({ op: "brain_asks", model, most: BRAIN_PARALLEL, ...capVars(this.env) }) : { asks: [] };
      if (asks.err) console.log(`alarm: brain ask failed: ${asks.err}`);
      if (asks.asks?.length) { // units of model work: the calls are async, the store is not held across them
        const t0 = Date.now();
        const replies = await Promise.all(asks.asks.map((m) => chatText(this.env, m, 6000, this.#extras("brain"), "brain", this.#at()))); // a unit lists many facts: the answer's cap would cut the JSON off
        console.log(`alarm: brain model units ${replies.length}, replies ${replies.map((x) => (x ? x.length : 0)).join("/")} chars, ${Date.now() - t0} ms`);
        for (const reply of replies) {
          const done = await this.#wasm({ op: "brain_answer", model, reply: reply || null, ...(this.env.SMRITI_FACT_OPS ? { ops: this.env.SMRITI_FACT_OPS } : {}) });
          if (done.err) console.log(`alarm: brain answer failed: ${done.err}`);
          if (!reply) break; // a failed unit delays the cursor; the units after it are asked again
        }
        r = { next: 0 };
      } else {
        r = await this.#wasm({ op: "brain_step", ...(model ? { model } : {}), ...capVars(this.env) });
        if (r.err) { console.log(`alarm: brain step failed: ${r.err}`); r = { next: null }; }
      }
      next = r.next;
      console.log(`alarm: brain (next ${next}) job ${JSON.stringify((await this.#wasm({ op: "brain_state", ...capVars(this.env) })).job)}`);
    }
    await this.#backfill();
    // Inside the handler this call replaces the alarm that is running; checking `getAlarm()` first (as `#arm` does for a request)
    // can see the running alarm and skip the new one, which ended the chain on the deployed host.
    if (next !== null && next !== undefined) {
      const at = Date.now() + Math.max(300, next === 0 ? 0 : next - Date.now());
      await this.ctx.storage.setAlarm(at);
      console.log(`alarm: next set in ${at - Date.now()} ms`);
    }
  }
  async #backfill() {
    const sql = this.ctx.storage.sql;
    sql.exec("CREATE TABLE IF NOT EXISTS smriti_job(k TEXT PRIMARY KEY, v INTEGER NOT NULL) WITHOUT ROWID");
    const fails = [...sql.exec("SELECT v FROM smriti_job WHERE k = 'fails'")][0]?.v ?? 0;
    console.log(`alarm: backfill (tries so far ${fails})`);
    const model = this.env.SMRITI_EMBED_MODEL;
    if (!model) return;
    try {
      const todo = await this.#wasm({ op: "missing", limit: batchSize(this.env), ...(readVars(this.env) ? { read: readVars(this.env) } : {}) });
      if (todo.err) throw new Error(todo.err);
      if (!todo.items.length) { sql.exec("DELETE FROM smriti_job"); return; } // drained: no model call, no new alarm
      // One request for the whole batch (the model's API takes a list).
      const got = await embedMany(this.env, todo.items.map(([, text]) => text), this.#at());
      if (!got) throw new Error("embedding failed");
      const items = todo.items.map(([id], i) => ({ id, model, vector: got.vectors[i] }));
      const dim = Math.min(items[0].vector.length, dimsCap(this.env));
      // The model or its width may have changed since the stored vectors were made: drop them all and start again.
      const re = await this.#wasm({ op: "reconcile", model, dim });
      if (re.err) throw new Error(re.err);
      if (re.reset) { sql.exec("DELETE FROM smriti_job"); await this.ctx.storage.setAlarm(Date.now() + 500); return; }
      const put = await this.#wasm({ op: "put", dim, items });
      if (put.err) throw new Error(put.err);
      sql.exec("DELETE FROM smriti_job");
      // A short batch means the queue is empty: no further alarm. A full one may have more behind it.
      if (todo.items.length >= batchSize(this.env) || put.reset) await this.ctx.storage.setAlarm(Date.now() + 500);
    } catch (e) {
      console.log(`alarm: backfill step failed: ${e?.message || e}`);
      if (fails + 1 >= 8) { console.log("alarm: backfill gave up; the next write that finds a failing model starts it again"); sql.exec("DELETE FROM smriti_job"); return; }
      sql.exec("INSERT OR REPLACE INTO smriti_job(k, v) VALUES ('fails', ?)", fails + 1);
      await this.ctx.storage.setAlarm(Date.now() + Math.min(2000 * 2 ** fails, 300000));
    }
  }
  #call(packed) {
    const call = this.exports.call(Number(packed >> 32n), Number(packed & 0xffffffffn));
    const ptr = Number(call >> 32n), len = Number(call & 0xffffffffn);
    const text = dec.decode(new Uint8Array(this.exports.memory.buffer, ptr, len));
    this.exports.mem_free(ptr, len);
    return JSON.parse(text);
  }
}

// ---- the OAuth library's records, in Durable Object SQLite (one object, nothing wakes it while idle) -------------------------
export class OauthKv extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.sql = ctx.storage.sql;
    this.sql.exec("CREATE TABLE IF NOT EXISTS kv(k TEXT PRIMARY KEY, v TEXT NOT NULL, meta TEXT, exp INTEGER)");
  }
  get(k) {
    const row = [...this.sql.exec("SELECT v, meta, exp FROM kv WHERE k = ?", k)][0];
    if (!row) return null;
    if (row.exp && row.exp * 1000 <= Date.now()) { this.sql.exec("DELETE FROM kv WHERE k = ?", k); return null; }
    return { v: row.v, meta: row.meta, exp: row.exp };
  }
  put(k, v, exp, meta) {
    this.sql.exec("INSERT INTO kv(k, v, meta, exp) VALUES (?, ?, ?, ?) ON CONFLICT(k) DO UPDATE SET v = excluded.v, meta = excluded.meta, exp = excluded.exp", k, v, meta, exp);
    this.sql.exec("DELETE FROM kv WHERE k IN (SELECT k FROM kv WHERE exp IS NOT NULL AND exp * 1000 <= ? LIMIT 20)", Date.now());
  }
  del(k) { this.sql.exec("DELETE FROM kv WHERE k = ?", k); }
  list(prefix, limit, cursor) {
    const rows = [...this.sql.exec("SELECT k, meta, exp FROM kv WHERE k >= ? AND k < ? AND k > ? AND (exp IS NULL OR exp * 1000 > ?) ORDER BY k LIMIT ?",
      prefix, prefix + "\u{10FFFF}", cursor || "", Date.now(), limit + 1)];
    return { rows: rows.slice(0, limit), more: rows.length > limit };
  }
}
/// The `KVNamespace` surface the library uses, over `OauthKv`.
class Kv {
  constructor(ns) { this.stub = ns.get(ns.idFromName("kv")); }
  async get(key, opts) {
    const r = await this.stub.get(key);
    if (!r) return null;
    return (typeof opts === "string" ? opts : opts?.type) === "json" ? JSON.parse(r.v) : r.v;
  }
  async getWithMetadata(key, opts) {
    const r = await this.stub.get(key);
    if (!r) return { value: null, metadata: null };
    return { value: (typeof opts === "string" ? opts : opts?.type) === "json" ? JSON.parse(r.v) : r.v, metadata: r.meta ? JSON.parse(r.meta) : null };
  }
  async put(key, value, opts = {}) {
    const exp = opts.expiration ?? (opts.expirationTtl ? Math.floor(Date.now() / 1000) + opts.expirationTtl : null);
    await this.stub.put(key, typeof value === "string" ? value : String(value), exp, opts.metadata === undefined ? null : JSON.stringify(opts.metadata));
  }
  async delete(key) { await this.stub.del(key); }
  async list(opts = {}) {
    const limit = Math.min(Math.max(opts.limit || 1000, 1), 1000);
    const { rows, more } = await this.stub.list(opts.prefix || "", limit, opts.cursor);
    const keys = rows.map((r) => ({ name: r.k, ...(r.exp ? { expiration: r.exp } : {}), ...(r.meta ? { metadata: JSON.parse(r.meta) } : {}) }));
    return more ? { keys, list_complete: false, cursor: keys[keys.length - 1].name } : { keys, list_complete: true };
  }
}

// ---- OAuth ----------------------------------------------------------------------------------------------------------
const servers = new Map();
function authorizationServer(origin) {
  let server = servers.get(origin);
  if (!server) {
    server = new OAuthAuthorizationServer({
      issuer: origin,
      resources: [`${origin}/mcp`],
      authorizeEndpoint: "/v1/oauth/authorize",
      tokenEndpoint: "/v1/oauth/token",
      clientRegistrationEndpoint: "/v1/oauth/register",
      scopesSupported: SCOPES,
      accessTokenTTL: 3600,
      refreshTokenTTL: 30 * DAY_S,
      clientRegistrationTTL: 7 * DAY_S,
      clientIdMetadataDocumentEnabled: true,
      onError: ({ status, code }) => console.log(`oauth ${status} ${code}`),
    });
    servers.set(origin, server);
  }
  return server;
}
const same = async (a, b) => { // equal, without telling where they differ
  const [x, y] = await Promise.all([a, b].map(async (s) => new Uint8Array(await crypto.subtle.digest("SHA-256", enc.encode(s)))));
  let d = 0; for (let i = 0; i < x.length; i++) d |= x[i] ^ y[i];
  return d === 0;
};

async function consentPage(request, url, server, env) {
  const oauth = server.getOAuthApi(env);
  const parsed = await oauth.parseAuthRequest(request);
  const details = await oauth.describeConsent(parsed);
  const consent = await oauth.beginConsent(parsed);
  const headers = consent.headers;
  headers.set("content-type", "text/html; charset=utf-8");
  headers.set("cache-control", "no-store");
  headers.set("content-security-policy", CSP);
  headers.set("x-content-type-options", "nosniff");
  headers.set("referrer-policy", "no-referrer");
  const asked = parsed.scope?.length ? parsed.scope : ["smriti:read"];
  const says = { "smriti:read": "search and read your notes", "smriti:write": "add, change and forget notes", "smriti:admin": "<strong>erase your whole store</strong>" };
  const who = details.clientDomain ? `Published by <strong>${escape(details.clientDomain)}</strong>.` : "This app registered itself: its name is not verified.";
  return new Response(`<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Connect ${escape(details.clientName)} to your Smriti</title>
<style>body{font:16px system-ui;margin:2rem auto;max-width:34rem;padding:0 1rem}button{font:inherit;padding:.5rem;margin:.25rem 0}input[type=password]{font:inherit;padding:.5rem;width:100%;box-sizing:border-box}#msg{color:#555}</style>
<h1>Connect ${escape(details.clientName)} to your Smriti?</h1>
<p>${who} Access will be sent to <strong>${escape(details.redirectHost)}</strong>.</p>
${details.redirectIsLoopback ? "<p><strong>This sends access to an app on your own computer.</strong> Continue only if you just started signing in from it.</p>" : ""}
<p>It asked to: ${asked.map((s) => says[s] || escape(s)).join("; ")}. You decide what it gets:</p>
<p><label><input type="checkbox" id="read" checked disabled> search and read your notes</label><br>
<label><input type="checkbox" id="write" ${asked.includes("smriti:write") ? "checked" : ""}> add, change and forget notes</label><br>
<label><input type="checkbox" id="admin" ${asked.includes("smriti:admin") ? "checked" : ""}> erase the whole store</label></p>
<p><label>Your setup secret (the value you gave <code>wrangler secret put SMRITI_OWNER_SECRET</code>)<input id="secret" type="password" autocomplete="off"></label></p>
<p><button id="yes">Allow</button> <button id="no">Deny</button></p>
<p id="msg" role="status"></p>
<script>
const handle = ${JSON.stringify(consent.handle)};
const say = (t) => { document.getElementById("msg").textContent = t; };
async function decide(decision) {
  const r = await fetch("/v1/oauth/authorize", { method: "POST", credentials: "same-origin", headers: { "content-type": "application/json" },
    body: JSON.stringify({ handle, decision, secret: document.getElementById("secret").value, query: location.search,
      scopes: ["smriti:read", ...["write", "admin"].filter((n) => document.getElementById(n).checked).map((n) => "smriti:" + n)] }) });
  const b = await r.json().catch(() => ({}));
  if (b.redirect) { location.href = b.redirect; return; }
  say(b.error || "That did not work. Start again from the app.");
}
document.getElementById("yes").onclick = () => decide("approve").catch(() => say("That did not work."));
document.getElementById("no").onclick = () => decide("deny").catch(() => say("That did not work."));
</script>`, { headers });
}

async function decide(request, url, server, env) {
  if (request.headers.get("origin") !== url.origin || !(request.headers.get("content-type") || "").startsWith("application/json")) {
    return json({ error: "Not from this page" }, 403);
  }
  const ask = await request.json().catch(() => ({}));
  const oauth = server.getOAuthApi(env);
  const handle = String(ask.handle || "");
  if (ask.decision !== "approve") {
    const denied = await oauth.denyConsent(request, handle);
    return json({ redirect: denied.redirectTo }, 200, { "set-cookie": denied.headers.get("set-cookie") || "" });
  }
  // Only the person who set the secret may approve; with none set, nobody may.
  const secret = env.SMRITI_OWNER_SECRET;
  if (!secret || typeof ask.secret !== "string" || !(await same(ask.secret, secret))) {
    return json({ error: secret ? "That is not the setup secret." : "No setup secret is set. Run: npx wrangler secret put SMRITI_OWNER_SECRET" }, 403);
  }
  const again = new URL(url);
  const q = String(ask.query || "");
  again.search = q.startsWith("?") ? q : `?${q}`;
  const kept = await oauth.parseAuthRequest(new Request(again, { method: "GET" }));
  // What the person ticked, never more than the service offers; read is always part of it.
  const granted = SCOPES.filter((sc) => sc === "smriti:read" || (Array.isArray(ask.scopes) && ask.scopes.includes(sc)));
  const approved = await oauth.approveConsent(request, handle, { scope: granted });
  const { redirectTo } = await oauth.completeAuthorization({ request: approved.request, userId: OWNER, metadata: {},
    scope: approved.request.scope, props: { owner: OWNER } });
  return json({ redirect: redirectTo }, 200, { "set-cookie": approved.headers.get("set-cookie") || "" });
}

const resourceServers = new Map();
/// The MCP endpoint as an OAuth resource: serves its RFC 9728 metadata, answers an unauthenticated call with the Bearer
/// challenge, and hands a valid token's scopes to `call`.
function resourceServer(origin, server) {
  let rs = resourceServers.get(origin);
  if (!rs) {
    rs = new OAuthResourceServer({
      resourceMetadata: { resource: `${origin}/mcp`, authorization_servers: [origin], bearer_methods_supported: ["header"], resource_name: "Smriti" },
      requiredScopes: ["smriti:read"],
      validateToken: (env) => (resource, token) => server.validateToken(resource, token, env),
      handler: { fetch: (request, env, ctx) => call(request, env, ctx.auth.scope.join(" "), String(ctx.auth.userId ?? ctx.auth.clientId ?? "oauth"), String(ctx.auth.clientId ?? "")) },
    });
    resourceServers.set(origin, rs);
  }
  return rs;
}

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    const server = authorizationServer(url.origin);
    const oauthEnv = { ...env, OAUTH_KV: new Kv(env.STORE_KV) };
    try {
      if (url.pathname === "/v1/oauth/authorize") {
        return request.method === "GET" ? await consentPage(request, url, server, oauthEnv) : await decide(request, url, server, oauthEnv);
      }
      if (url.pathname.startsWith("/.well-known/oauth-protected-resource") || url.pathname === "/mcp") {
        // An optional static token for scripts that cannot do OAuth: read and write, never admin; none unless the person set one.
        const bearer = (request.headers.get("authorization") || "").match(/^Bearer (\S{1,4096})$/)?.[1];
        if (bearer && env.SMRITI_API_TOKEN && (await same(bearer, env.SMRITI_API_TOKEN))) {
          const s = storeOf(request.headers, true); // only this caller may name a store (stores.mjs)
          if (s.error) return json({ error: s.error }, 400);
          return await call(request, env, "smriti:read smriti:write", "api-token", "", s);
        }
        return await resourceServer(url.origin, server).fetch(request, oauthEnv, ctx);
      }
      if (url.pathname.startsWith("/.well-known/") || url.pathname.startsWith("/v1/oauth/")) return await server.fetch(request, oauthEnv, ctx);
      if (url.pathname === "/v1/admin/erase-store") {
        // The deployment owner erases one store (the default one unless a name is given). Never reachable with the API token or OAuth.
        const bearer = (request.headers.get("authorization") || "").match(/^Bearer (\S{1,4096})$/)?.[1];
        if (request.method !== "POST" || !bearer || !env.SMRITI_OWNER_SECRET || !(await same(bearer, env.SMRITI_OWNER_SECRET))) return new Response("{}", { status: 401 });
        const named = new URL(request.url).searchParams.get("store");
        const s = named ? storeOf(new Headers({ [STORE_HEADER]: named }), true) : storeOf(new Headers(), false);
        if (s.error) return json({ error: s.error }, 400);
        return json(await env.STORE.get(env.STORE.idFromName(s.name)).wipe(s.store));
      }
      if (url.pathname === "/v1/admin/export-store" || url.pathname === "/v1/admin/import-store") {
        // Move a whole store out of or into this deployment, a page per request (the owner secret only, as for erase-store).
        const bearer = (request.headers.get("authorization") || "").match(/^Bearer (\S{1,4096})$/)?.[1];
        if (request.method !== "POST" || !bearer || !env.SMRITI_OWNER_SECRET || !(await same(bearer, env.SMRITI_OWNER_SECRET))) return new Response("{}", { status: 401 });
        const named = url.searchParams.get("store");
        const s = named ? storeOf(new Headers({ [STORE_HEADER]: named }), true) : storeOf(new Headers(), false);
        if (s.error) return json({ error: s.error }, 400);
        const ask = await request.json().catch(() => null);
        if (!ask) return json({ error: "a JSON body is required" }, 400);
        const out = await env.STORE.get(env.STORE.idFromName(s.name)).move(url.pathname.endsWith("export-store") ? "export_page" : "import_page",
          url.pathname.endsWith("export-store") ? { table: ask.table ?? 0, offset: ask.offset ?? 0 } : { lines: ask.lines });
        return json(out, out.error ? 400 : 200);
      }
      if (url.pathname === "/__test/sql" && env.SMRITI_TEST_OPS === "1") {
        // Proofs only (SMRITI_TEST_OPS=1, set by parity.sh): see the local host's route of the same name.
        const bearer = (request.headers.get("authorization") || "").match(/^Bearer (\S{1,4096})$/)?.[1];
        if (request.method !== "POST" || !bearer || !env.SMRITI_OWNER_SECRET || !(await same(bearer, env.SMRITI_OWNER_SECRET))) return new Response("{}", { status: 401 });
        return await env.STORE.get(env.STORE.idFromName(OWNER)).testSql(await request.text());
      }
      if (url.pathname === "/") return new Response("Smriti: connect an MCP client to /mcp\n", { headers: { "content-type": "text/plain" } });
    } catch (e) {
      if (e instanceof AuthorizationError && e.redirectTo) return Response.redirect(e.redirectTo, 302);
      if (e instanceof AuthorizationError) return html(`<h1>This request cannot be approved</h1><p>${escape(e.description || "Start again from the app.")}</p>`, 400);
      if (e instanceof CimdFetchError) return html("<h1>This app could not be verified</h1><p>Its published description could not be fetched. Start again from the app.</p>", 400);
      throw e;
    }
    return new Response("Not found", { status: 404 });
  },
};

/// One MCP message for a caller with `scopes`, answered by the person's object.
async function call(request, env, scopes, principal, client = "", which = storeOf(new Headers(), false)) {
  if (request.method !== "POST") return new Response(null, { status: 405, headers: { allow: "POST" } });
  const body = await request.text();
  if (body.length > 262144) return json({ error: "request too large" }, 413);
  const t0 = performance.now();
  const stub = env.STORE.get(env.STORE.idFromName(which.name));
  const result = await stub.rpc(scopes, body, principal, client, which.store);
  const { body: reply, embedMs } = result;
  const total = performance.now() - t0;
  const timing = { "server-timing": `store;dur=${Math.max(0, total - embedMs).toFixed(1)}, model;dur=${embedMs.toFixed(1)}` };
  if (reply === null || reply === undefined) return new Response(null, { status: 202, headers: timing });
  return new Response(reply, { headers: { "content-type": "application/json", "cache-control": "no-store", ...timing } });
}

// The ordered list of hooks for the Cloudflare host (see "Hooks" in the README). Off unless one is configured; with none,
// worker.mjs never imports a code path from here that changes a call.
//
// Configuration: the variable SMRITI_HOOKS, JSON:
//   [{ "id": "audit", "binding": "AUDIT_SVC" | "url": "https://...", "kind": "hook",
//      "ops": ["remember", "update"], "failure": "closed" | "open", "timeout_ms": 5000 }, ...]
// A `url` may contain `{store}`: it is replaced by the name of the store the call belongs to (stores.mjs), so one deployment with many
// stores calls back the right owner (e.g. https://gw.example/t/{store}/smriti/hook).
// `binding` names a service binding of the Worker (its fetch is called); `url` is a base URL. The bearer token of an entry is the
// secret SMRITI_HOOK_TOKEN_<ID> (the id upper-cased, other characters as `_`). `ops` defaults to every operation; `failure`
// defaults to "closed"; `timeout_ms` to 5000.
//
// The object's wasm is synchronous, so the hooks (outside services) are asked first and the wasm is then run with their answers:
//   1. wasm `hook_plan` lists the calls in the message (name, arguments, targets), running nothing;
//   2. for each call, the entries that listen to it are asked in order: POST /before. A hook answers
//      {verdict:"allow"|"deny", reason?, args?, scope?}; `args` replaces the call's arguments, `scope` narrows it. The first deny stops
//      the chain, and the entries that had allowed hear `done` with `no_effect`;
//   3. memory_answer: the notes it would offer go to each entry's /after before any reaches the model;
//   4. the wasm runs the message with the answers (a call nobody answered for is refused);
//   5. /after on what search, item and export return (a hook may only remove notes or redact their text; anything else is dropped);
//   6. /done (or /error then /done) tells every entry that allowed the call how it ended.
// A remote hook cannot join the write's storage transaction: that is only possible for code running in the object's own process.
// An entry that cannot be reached or times out is a deny (failure "closed") or is skipped (failure "open").

const MIGRATION = "see \"Migrating from an authorizer\" in CHANGELOG.md (0.6.0)";
const DEFAULT_TIMEOUT_MS = 5000;
const WRITES = new Set(["memory_remember", "memory_update", "memory_forget", "memory_erase", "memory_import_chat", "memory_resolve", "memory_person"]);

/// The same rule as the Rust `OpSet`: names with or without the `memory_` prefix, plus the groups "writes" and "reads".
function opMatcher(ops) {
  if (ops == null) return () => true;
  if (!Array.isArray(ops) || !ops.every((o) => typeof o === "string")) throw new Error("SMRITI_HOOKS: ops must be a list of names");
  const names = new Set(ops.map((o) => o.replace(/^memory_/, "")));
  return (op) => names.has(op.replace(/^memory_/, "")) || (names.has("writes") && WRITES.has(op)) || (names.has("reads") && !WRITES.has(op));
}

/// The configured entries, in order, each with a client. `[]` when nothing is configured. Throws on a malformed list (the
/// host should refuse to serve rather than run without the hooks the owner asked for).
export function hooksOf(env, store = "owner") {
  let list;
  if (env.SMRITI_AUTHORIZER || env.SMRITI_AUTHORIZER_URL) {
    throw new Error(`SMRITI_AUTHORIZER and SMRITI_AUTHORIZER_URL were removed in 0.6.0; list the service as a plain hook in SMRITI_HOOKS; ${MIGRATION}`);
  }
  if (env.SMRITI_HOOKS) {
    list = typeof env.SMRITI_HOOKS === "string" ? JSON.parse(env.SMRITI_HOOKS) : env.SMRITI_HOOKS;
    if (!Array.isArray(list)) throw new Error("SMRITI_HOOKS must be a JSON list");
  } else return [];
  return list.map((c, i) => {
    const id = String(c.id ?? `h${i}`);
    const kind = c.kind ?? "hook";
    if (kind === "authorizer") throw new Error(`SMRITI_HOOKS[${i}]: kind "authorizer" was removed in 0.6.0; list it as a plain hook (before / after / done / error); ${MIGRATION}`);
    if (kind !== "hook") throw new Error(`SMRITI_HOOKS[${i}]: kind must be "hook"`);
    const failure = c.failure ?? "closed";
    if (failure !== "closed" && failure !== "open") throw new Error(`SMRITI_HOOKS[${i}]: failure must be "closed" or "open"`);
    const binding = c.binding ? env[c.binding] : null;
    if (c.binding && !binding) throw new Error(`SMRITI_HOOKS[${i}]: no service binding named ${c.binding}`);
    if (!binding && !c.url) throw new Error(`SMRITI_HOOKS[${i}]: binding or url is required`);
    const timeoutMs = Number.isFinite(c.timeout_ms) && c.timeout_ms > 0 ? c.timeout_ms : DEFAULT_TIMEOUT_MS;
    const token = env[`SMRITI_HOOK_TOKEN_${id.toUpperCase().replace(/[^A-Z0-9]/g, "_")}`];
    const entry = { id, kind, failure, covers: opMatcher(c.ops), timeoutMs };
    entry.post = async (path, payload) => {
      const init = { method: "POST", signal: AbortSignal.timeout(timeoutMs), headers: { "content-type": "application/json", ...(token ? { authorization: `Bearer ${token}` } : {}) }, body: JSON.stringify(payload) };
      const r = binding ? await binding.fetch(`https://hook${path}`, init) : await fetch(`${c.url.replace(/\/$/, "").replaceAll("{store}", encodeURIComponent(store))}${path}`, init);
      if (!r.ok) throw new Error(`hook ${id} ${path}: HTTP ${r.status}`);
      return r.json();
    };
    return entry;
  });
}

const narrowList = (a, b) => (a == null ? b : b == null ? a : a.filter((x) => b.includes(x)));
/// Two scopes together: a note must be inside both.
export function narrow(a, b) {
  if (!a) return b ?? undefined;
  if (!b) return a;
  // A note must pass one rule of each side: the first list of rules stays `any_of`, the others are kept beside it.
  const groups = [a, b].flatMap((s) => [...(s.any_of != null ? [s.any_of] : []), ...(s.and_any_of ?? [])]);
  const [any_of, ...rest] = groups;
  return { subjects: narrowList(a.subjects, b.subjects), kinds: narrowList(a.kinds, b.kinds), ...(any_of != null ? { any_of } : {}), ...(rest.length ? { and_any_of: rest } : {}) };
}
const isScope = (s) => s && (s.subjects != null || s.kinds != null || s.any_of != null || s.and_any_of != null);

/// The optional `client` field of a hook request: which client is behind the connection (an OAuth client id); absent when unknown.
const who = (client) => (client ? { client: String(client).slice(0, 256) } : {});

async function tell(entry, rid, principal, name, effect, error, client) {
  for (let i = 0; i < 2; i++) {
    try {
      if (!effect && error) await entry.post("/error", { request_id: rid, principal, ...who(client), op: name, error }).catch(() => {});
      await entry.post("/done", { request_id: rid, principal, ...who(client), op: name, outcome: effect ? "effect" : "no_effect" });
      return true;
    } catch (e) { console.log(`hook ${entry.id} done failed: ${e?.message || e}`); }
  }
  return false;
}

/// Runs the entries that listen to one planned call, in order. Returns `{rid, deny?, args, scope, allowed: [entry]}`.
async function before(entries, principal, op, client) {
  const rid = crypto.randomUUID();
  const st = { rid, name: op.name, args: op.args, scope: undefined, allowed: [], seq: op.seq, targets: op.targets, changed: false };
  const release = async () => { for (const e of st.allowed.splice(0)) await tell(e, rid, principal, op.name, false, undefined, client); };
  for (const e of entries) {
    if (!e.covers(op.name)) continue;
    let r;
    try {
      r = await e.post("/before", { request_id: rid, principal, ...who(client), op: { name: op.name, args: st.args, targets: op.targets, scope: st.scope ?? null } });
    } catch (err) {
      console.log(`hook ${e.id} before failed: ${err?.message || err}`);
      if (e.failure === "open") { st.allowed.push(e); continue; }
      await release();
      return { ...st, deny: `hook ${e.id} could not be reached` };
    }
    if (r?.verdict === "deny") { await release(); return { ...st, deny: typeof r.reason === "string" ? r.reason.slice(0, 200) : "denied" }; }
    if (r?.verdict !== "allow") {
      if (e.failure === "open") { st.allowed.push(e); continue; }
      await release();
      return { ...st, deny: `hook ${e.id} gave no verdict` };
    }
    if (r.args && typeof r.args === "object" && !Array.isArray(r.args)) { st.args = r.args; st.changed = true; }
    if (isScope(r.scope)) st.scope = narrow(st.scope, { subjects: r.scope.subjects ?? undefined, kinds: r.scope.kinds ?? undefined, any_of: r.scope.any_of ?? undefined, and_any_of: r.scope.and_any_of ?? undefined });
    st.allowed.push(e);
  }
  return st;
}

/// For each of `have`, the entry of `got` (what a hook returned) that stands for it, or undefined; each used once: the one with
/// the same text where there is one, else the next with the same key (a redacted text). One note can have several entries (its facts).
function matchBack(have, got) {
  const left = [...got], out = new Array(have.length);
  for (const exact of [true, false]) {
    have.forEach((h, i) => {
      if (out[i]) return;
      const j = left.findIndex((g) => g?.key === h.key && (!exact || g.text === h.text));
      if (j >= 0) out[i] = left.splice(j, 1)[0];
    });
  }
  return out;
}

/// `after` for a list of notes `[{key, kind, subject, text}]`: each listening hook may only remove notes or redact text.
async function afterNotes(st, principal, name, notes, client) {
  let cur = notes;
  for (const e of st.allowed) {
    if (!e.covers(name)) continue;
    try {
      const r = await e.post("/after", { request_id: st.rid, principal, ...who(client), op: name, output: { notes: cur } });
      if (!Array.isArray(r?.notes)) throw new Error("no notes in the reply");
      cur = matchBack(cur, r.notes).flatMap((n, i) => (n ? [{ ...cur[i], text: typeof n.text === "string" ? n.text : cur[i].text }] : []));
    } catch (err) {
      console.log(`hook ${e.id} after failed: ${err?.message || err}`);
      if (e.failure !== "open") cur = [];
    }
  }
  return cur;
}

/// Runs one MCP message under the list. `wasm(obj)` calls the object's wasm; `common` is what every call carries; `answer` is `{question}`
/// when the message is a `memory_answer`, and `chat(messages)` makes the (async) model call.
/// Returns `{out, chat}`: the wasm's reply (already narrowed by the hooks' `after`) and the model's text.
export async function hookedRpc(entries, principal, wasm, { scopes, body, common, answer, chat, client, rerank }) {
  // 1. what the message would do
  const plan = await wasm({ op: "hook_plan", scopes, body, hooks: {}, ...common });
  if (plan.err) throw new Error(plan.err);
  // 2. the chain, for each call
  const states = [];
  for (const op of plan.ops) states.push(await before(entries, principal, op, client));
  // A read's candidates are scored under the scope the hooks gave it.
  const reading = states.find((s) => (s.name === "memory_search" || s.name === "memory_answer") && !s.deny);
  if (reading) await rerank?.(reading.scope);
  // 3. memory_answer: which notes may reach the model
  let answerKeys = null, text;
  const answering = states.find((s) => s.name === "memory_answer" && !s.deny);
  let question = answer?.question;
  if (answer && answering) {
    if (typeof answering.args?.question === "string") question = answering.args.question;
    const auth = { scope: answering.scope };
    const own = answer.scope ? { scope: answer.scope } : {};
    const cand = await wasm({ op: "answer_prepare", question, ...own, auth: { ...auth, candidates: true }, ...common });
    if (!cand.err) {
      let notes = cand.candidates.map((c) => ({ key: c.id, kind: c.kind, subject: c.subject, text: "" }));
      notes = await afterNotes(answering, principal, "memory_answer", notes, client);
      answerKeys = notes.map((n) => n.key);
      const prep = await wasm({ op: "answer_prepare", question, ...own, auth: { ...auth, results: answerKeys }, ...common });
      if (!prep.err && prep.notes > 0) text = await chat(prep.messages);
    }
  }
  // 4. the call, with the answers. A rewritten text cannot keep the vector computed from the original: such a note is stored without
  // one and the object's backfill gives it one.
  const calls = states.map((s) => ({ seq: s.seq, name: s.name, ...(s.deny != null ? { deny: s.deny } : {}), ...(s.changed ? { args: s.args } : {}), ...(s.scope ? { scope: s.scope } : {}) }));
  const run = states.some((s) => s.changed) ? { ...common, embed: undefined, dim: undefined } : common;
  const out = await wasm({ scopes, body, principal, ...who(client), hooks: { calls, answer_keys: answerKeys }, ...run, ...(text !== undefined ? { chat: text } : {}) });
  if (out.err) return { out, chat: text };
  // 5. after: on what search, item and export return
  const request = JSON.parse(body);
  const items = Array.isArray(request) ? request : [request];
  let replies = out.body == null ? [] : JSON.parse(out.body);
  const batch = Array.isArray(replies);
  if (!batch) replies = [replies];
  const replyAt = (seq) => { let n = 0; for (let i = 0; i < seq; i++) if (typeof items[i]?.method === "string" && items[i].id != null) n++; return n; };
  const effects = new Map((out.finished ?? []).map((f) => [f.seq, f.effect]));
  let narrowed = false;
  for (const s of states) {
    if (s.deny != null || !["memory_search", "memory_item", "memory_export"].includes(s.name) || !effects.get(s.seq)) continue;
    const r = replies[replyAt(s.seq)]?.result;
    const sc = r?.structuredContent;
    if (!sc || r.isError) continue;
    const list = s.name === "memory_search" ? sc.hits : s.name === "memory_export" ? sc.notes : [sc];
    const notes = await afterNotes(s, principal, s.name, list.map((n) => ({ key: n.key, kind: n.kind, subject: n.subject, text: n.text ?? "" })), client);
    if (notes.length === list.length && notes.every((n, i) => n.text === (list[i].text ?? ""))) continue;
    const found = matchBack(list.map((n) => ({ key: n.key, text: n.text ?? "" })), notes);
    const kept = list.flatMap((n, i) => (found[i] ? [{ ...n, ...(n.text !== undefined ? { text: found[i].text } : {}) }] : []));
    if (s.name === "memory_item") {
      if (!kept.length) { replies[replyAt(s.seq)].result = { content: [{ type: "text", text: "No note with that key" }], isError: true }; narrowed = true; continue; }
      r.structuredContent = kept[0];
    } else if (s.name === "memory_search") r.structuredContent = { ...sc, hits: kept, count: kept.length };
    else r.structuredContent = { ...sc, notes: kept, count: kept.length };
    if (r.structuredContent) r.content = [{ type: "text", text: JSON.stringify(r.structuredContent) }];
    narrowed = true;
  }
  if (narrowed) out.body = JSON.stringify(batch ? replies : replies[0]);
  // 6. done
  for (const s of states) {
    if (s.deny != null) continue;
    const effect = effects.get(s.seq) ?? false;
    let error;
    if (!effect) {
      const r = replies[replyAt(s.seq)]?.result;
      error = r?.isError ? String(r.content?.[0]?.text ?? "failed").slice(0, 300) : undefined;
    }
    for (const e of s.allowed) await tell(e, s.rid, principal, s.name, effect, error, client);
  }
  return { out, chat: text };
}

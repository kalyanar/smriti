// The ordered list of hooks for the Cloudflare host (see "Hooks" in the README). Off unless one is configured; with none,
// worker.mjs never imports a code path from here that changes a call.
//
// Configuration: the variable SMRITI_HOOKS, JSON:
//   [{ "id": "audit", "binding": "AUDIT_SVC" | "url": "https://...", "kind": "hook" | "authorizer",
//      "ops": ["remember", "update"], "failure": "closed" | "open", "timeout_ms": 5000 }, ...]
// `binding` names a service binding of the Worker (its fetch is called); `url` is a base URL. The bearer token of an entry is the
// secret SMRITI_HOOK_TOKEN_<ID> (the id upper-cased, other characters as `_`). `ops` defaults to every operation; `failure`
// defaults to "closed"; `timeout_ms` to 5000. Without SMRITI_HOOKS, SMRITI_AUTHORIZER(_URL) (+ SMRITI_AUTHORIZER_TOKEN) is a list
// of one authorizer entry.
//
// The object's wasm is synchronous, so the hooks (outside services) are asked first and the wasm is then run with their answers:
//   1. authorizer entries: scope(principal) once per request, narrowing what the call may see;
//   2. wasm `hook_plan` lists the calls in the message (name, arguments, targets), running nothing;
//   3. for each call, the entries that listen to it are asked in order: POST /before (a hook) or /check (an authorizer). A hook answers
//      {verdict:"allow"|"deny", reason?, args?, scope?}; `args` replaces the call's arguments, `scope` narrows it. The first deny stops
//      the chain, and the entries that had allowed hear `done` with `no_effect`;
//   4. memory_answer: the notes it would offer go to each entry's /filter (authorizer) or /after (hook) before any reaches the model;
//   5. the wasm runs the message with the answers (a call nobody answered for is refused);
//   6. /after on what search, item and export return (a hook may only remove notes or redact their text; anything else is dropped);
//   7. /done (or /error then /done) tells every entry that allowed the call how it ended.
// A remote hook cannot join the write's storage transaction: that is only possible for code running in the object's own process.
// An entry that cannot be reached or times out is a deny (failure "closed") or is skipped (failure "open").
import { authorizerOf, authorizedRpc } from "./authz.mjs";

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
export function hooksOf(env) {
  let list;
  if (env.SMRITI_HOOKS) {
    list = typeof env.SMRITI_HOOKS === "string" ? JSON.parse(env.SMRITI_HOOKS) : env.SMRITI_HOOKS;
    if (!Array.isArray(list)) throw new Error("SMRITI_HOOKS must be a JSON list");
  } else if (env.SMRITI_AUTHORIZER || env.SMRITI_AUTHORIZER_URL) {
    return [{ id: "authorizer", kind: "authorizer", legacy: true, covers: () => true, failure: "closed", client: authorizerOf(env) }];
  } else return [];
  return list.map((c, i) => {
    const id = String(c.id ?? `h${i}`);
    const kind = c.kind ?? "hook";
    if (kind !== "hook" && kind !== "authorizer") throw new Error(`SMRITI_HOOKS[${i}]: kind must be "hook" or "authorizer"`);
    const failure = c.failure ?? "closed";
    if (failure !== "closed" && failure !== "open") throw new Error(`SMRITI_HOOKS[${i}]: failure must be "closed" or "open"`);
    const binding = c.binding ? env[c.binding] : null;
    if (c.binding && !binding) throw new Error(`SMRITI_HOOKS[${i}]: no service binding named ${c.binding}`);
    if (!binding && !c.url) throw new Error(`SMRITI_HOOKS[${i}]: binding or url is required`);
    const timeoutMs = Number.isFinite(c.timeout_ms) && c.timeout_ms > 0 ? c.timeout_ms : DEFAULT_TIMEOUT_MS;
    const token = env[`SMRITI_HOOK_TOKEN_${id.toUpperCase().replace(/[^A-Z0-9]/g, "_")}`];
    const entry = { id, kind, failure, covers: opMatcher(c.ops), timeoutMs };
    if (kind === "authorizer") {
      entry.client = authorizerOf({ SMRITI_AUTHORIZER: binding || undefined, SMRITI_AUTHORIZER_URL: binding ? undefined : c.url, SMRITI_AUTHORIZER_TOKEN: token }, { timeoutMs });
    } else {
      entry.post = async (path, payload) => {
        const init = { method: "POST", signal: AbortSignal.timeout(timeoutMs), headers: { "content-type": "application/json", ...(token ? { authorization: `Bearer ${token}` } : {}) }, body: JSON.stringify(payload) };
        const r = binding ? await binding.fetch(`https://hook${path}`, init) : await fetch(`${c.url.replace(/\/$/, "")}${path}`, init);
        if (!r.ok) throw new Error(`hook ${id} ${path}: HTTP ${r.status}`);
        return r.json();
      };
    }
    return entry;
  });
}

const narrowList = (a, b) => (a == null ? b : b == null ? a : a.filter((x) => b.includes(x)));
/// Two scopes together: a note must be inside both.
export function narrow(a, b) {
  if (!a) return b ?? undefined;
  if (!b) return a;
  return { subjects: narrowList(a.subjects, b.subjects), kinds: narrowList(a.kinds, b.kinds) };
}
const isScope = (s) => s && (s.subjects != null || s.kinds != null);

/// The optional `client` field of a hook request: which client is behind the connection (an OAuth client id); absent when unknown.
const who = (client) => (client ? { client: String(client).slice(0, 256) } : {});

async function tell(entry, rid, principal, name, effect, error, client) {
  for (let i = 0; i < 2; i++) {
    try {
      if (entry.kind === "authorizer") await entry.client.settle(rid, effect);
      else {
        if (!effect && error) await entry.post("/error", { request_id: rid, principal, ...who(client), op: name, error }).catch(() => {});
        await entry.post("/done", { request_id: rid, principal, ...who(client), op: name, outcome: effect ? "effect" : "no_effect" });
      }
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
    if (e.kind === "authorizer") {
      let allowedAny = false, deny = null, unreachable = false;
      const targets = op.targets.length ? op.targets : [{ kind: "", subject: "", id: "" }];
      for (const t of targets) {
        const d = await e.client.check(rid, principal, op.name, t);
        if (d.allow) allowedAny = true;
        else if (d.unreachable && e.failure === "open") { allowedAny = true; unreachable = true; }
        else deny ??= d.reason;
      }
      if (deny != null) {
        if (allowedAny && !unreachable) await e.client.settle(rid, false);
        await release();
        return { ...st, deny };
      }
      st.allowed.push(e);
    } else {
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
      if (isScope(r.scope)) st.scope = narrow(st.scope, { subjects: r.scope.subjects ?? undefined, kinds: r.scope.kinds ?? undefined });
      st.allowed.push(e);
    }
  }
  return st;
}

/// `after` for a list of notes `[{key, kind, subject, text}]`: each listening hook may only remove notes or redact text.
async function afterNotes(st, principal, name, notes, client) {
  let cur = notes;
  for (const e of st.allowed) {
    if (e.kind !== "hook" || !e.covers(name)) continue;
    try {
      const r = await e.post("/after", { request_id: st.rid, principal, ...who(client), op: name, output: { notes: cur } });
      if (!Array.isArray(r?.notes)) throw new Error("no notes in the reply");
      const next = [];
      for (const n of r.notes) {
        const was = cur.find((c) => c.key === n?.key);
        if (was && !next.some((x) => x.key === was.key)) next.push({ ...was, text: typeof n.text === "string" ? n.text : was.text });
      }
      cur = next;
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
export async function hookedRpc(entries, principal, wasm, { scopes, body, common, answer, chat, client }) {
  // A list of exactly the old authorizer takes the old path, unchanged.
  if (entries.length === 1 && entries[0].legacy) return authorizedRpc(entries[0].client, principal, wasm, { scopes, body, common, answer, chat });
  // 1. what each authorizer lets the principal see at all
  let scope;
  for (const e of entries) {
    if (e.kind !== "authorizer") continue;
    try {
      const s = await e.client.scope(principal);
      if (isScope(s)) scope = narrow(scope, s);
    } catch (err) {
      if (e.failure !== "open") throw err; // the connection is refused
    }
  }
  const hscope = isScope(scope) ? scope : undefined;
  // 2. what the message would do
  const plan = wasm({ op: "hook_plan", scopes, body, hooks: { scope: hscope }, ...common });
  if (plan.err) throw new Error(plan.err);
  // 3. the chain, for each call
  const states = [];
  for (const op of plan.ops) states.push(await before(entries, principal, op, client));
  // 4. memory_answer: which notes may reach the model
  let answerKeys = null, text;
  const answering = states.find((s) => s.name === "memory_answer" && !s.deny);
  let question = answer?.question;
  if (answer && answering) {
    if (typeof answering.args?.question === "string") question = answering.args.question;
    const auth = { scope: hscope && answering.scope ? narrow(hscope, answering.scope) : (answering.scope ?? hscope) };
    const cand = wasm({ op: "answer_prepare", question, auth: { ...auth, candidates: true }, ...common });
    if (!cand.err) {
      let notes = cand.candidates.map((c) => ({ key: c.id, kind: c.kind, subject: c.subject, text: "" }));
      for (const e of answering.allowed) {
        if (e.kind === "authorizer") {
          const ok = await e.client.filter(answering.rid, principal, "memory_answer", notes.map((n) => ({ id: n.key, kind: n.kind, subject: n.subject })));
          notes = notes.filter((n) => ok.includes(n.key));
        }
      }
      notes = await afterNotes(answering, principal, "memory_answer", notes, client);
      answerKeys = notes.map((n) => n.key);
      const prep = wasm({ op: "answer_prepare", question, auth: { ...auth, results: answerKeys }, ...common });
      if (!prep.err && prep.notes > 0) text = await chat(prep.messages);
    }
  }
  // 5. the call, with the answers. A rewritten text cannot keep the vector computed from the original: such a note is stored without
  // one and the object's backfill gives it one.
  const calls = states.map((s) => ({ seq: s.seq, name: s.name, ...(s.deny != null ? { deny: s.deny } : {}), ...(s.changed ? { args: s.args } : {}), ...(s.scope ? { scope: s.scope } : {}) }));
  const run = states.some((s) => s.changed) ? { ...common, embed: undefined, dim: undefined } : common;
  const out = wasm({ scopes, body, principal, ...who(client), hooks: { scope: hscope, calls, answer_keys: answerKeys }, ...run, ...(text !== undefined ? { chat: text } : {}) });
  if (out.err) return { out, chat: text };
  // 6. after: on what search, item and export return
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
    const kept = list.filter((n) => notes.some((x) => x.key === n.key)).map((n) => ({ ...n, ...(n.text !== undefined ? { text: notes.find((x) => x.key === n.key).text } : {}) }));
    if (s.name === "memory_item") {
      if (!kept.length) { replies[replyAt(s.seq)].result = { content: [{ type: "text", text: "No note with that key" }], isError: true }; narrowed = true; continue; }
      r.structuredContent = kept[0];
    } else if (s.name === "memory_search") r.structuredContent = { ...sc, hits: kept, count: kept.length };
    else r.structuredContent = { ...sc, notes: kept, count: kept.length };
    if (r.structuredContent) r.content = [{ type: "text", text: JSON.stringify(r.structuredContent) }];
    narrowed = true;
  }
  if (narrowed) out.body = JSON.stringify(batch ? replies : replies[0]);
  // 7. done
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

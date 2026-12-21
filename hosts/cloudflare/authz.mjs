// The optional authorizer for the Cloudflare host (see "Authorizer hooks" in the README). Off unless one is configured; with none,
// worker.mjs never imports a code path from here that changes a call.
//
// The object's wasm is synchronous, so the authorizer (an outside service) is asked first and the wasm is then run with the answers:
//   1. scope(principal)             once per connection request: what the principal may see (a limit on subjects and kinds);
//   2. wasm `auth_plan`             lists what the message would check, in order, running nothing;
//   3. check(...) for each          allow or deny (a failure to answer is a deny);
//   4. memory_answer: wasm lists the notes it would offer, filter(...) says which may be used, and only those are offered;
//   5. the call runs with the answers (anything not answered is refused), inside the object's storage transaction;
//   6. settle(...) tells the authorizer whether each allowed request had an effect or none.
// Configure with a service binding `SMRITI_AUTHORIZER` (its fetch is called) or `SMRITI_AUTHORIZER_URL` (base URL, plus the optional
// secret `SMRITI_AUTHORIZER_TOKEN` sent as a bearer). Paths: POST /scope, /check, /settle, /filter; JSON in, JSON out.

const TIMEOUT_MS = 5000;

/// The client, or null when no authorizer is configured.
export function authorizerOf(env, { timeoutMs = TIMEOUT_MS } = {}) {
  const binding = env.SMRITI_AUTHORIZER;
  const base = env.SMRITI_AUTHORIZER_URL;
  if (!binding && !base) return null;
  const post = async (path, payload) => {
    const init = { method: "POST", signal: AbortSignal.timeout(timeoutMs), headers: { "content-type": "application/json",
      ...(env.SMRITI_AUTHORIZER_TOKEN ? { authorization: `Bearer ${env.SMRITI_AUTHORIZER_TOKEN}` } : {}) }, body: JSON.stringify(payload) };
    const r = binding ? await binding.fetch(`https://authorizer${path}`, init) : await fetch(`${base.replace(/\/$/, "")}${path}`, init);
    if (!r.ok) throw new Error(`authorizer ${path}: HTTP ${r.status}`);
    return r.json();
  };
  return {
    /// `{subjects?, kinds?}`; throws when the authorizer refuses or cannot be reached (the connection is refused).
    async scope(principal) {
      const s = await post("/scope", { principal });
      const list = (v) => (Array.isArray(v) && v.every((x) => typeof x === "string") ? v : v == null ? undefined : (() => { throw new Error("authorizer /scope: bad list"); })());
      return { subjects: list(s?.subjects), kinds: list(s?.kinds) };
    },
    /// `{allow: true}` or `{allow: false, reason}`. Any failure is a deny.
    async check(request_id, principal, action, target) {
      try {
        const d = await post("/check", { request_id, principal, action, target });
        if (d?.decision === "allow") return { allow: true };
        return { allow: false, reason: typeof d?.reason === "string" ? d.reason.slice(0, 200) : "denied" };
      } catch (e) {
        console.log(`authorizer check failed: ${e?.message || e}`);
        return { allow: false, reason: "the authorizer could not be reached", unreachable: true };
      }
    },
    /// Best effort, once more on failure: the authorizer must treat an unsettled request as expired.
    async settle(request_id, effect) {
      for (let i = 0; i < 2; i++) {
        try { await post("/settle", { request_id, effect: effect ? "effect" : "no_effect" }); return true; } catch (e) { console.log(`authorizer settle failed: ${e?.message || e}`); }
      }
      return false;
    },
    /// The ids (note keys) of `targets` that may be used; a failure lets none through.
    async filter(request_id, principal, action, targets) {
      try {
        const r = await post("/filter", { request_id, principal, action, targets });
        const known = new Set(targets.map((t) => t.id));
        return Array.isArray(r?.allow) ? r.allow.filter((k) => known.has(k)) : [];
      } catch (e) {
        console.log(`authorizer filter failed: ${e?.message || e}`);
        return [];
      }
    },
  };
}

/// Runs one MCP message under the authorizer. `wasm(obj)` calls the object's wasm; `common` is what every call carries (embedding, brain
/// switch); `answer` is `{question}` when the message is a `memory_answer`, and `chat(messages)` makes the (async) model call.
/// Returns `{out, chat}`: the wasm's reply (with `settled`, already sent to the authorizer) and the model's text.
export async function authorizedRpc(az, principal, wasm, { scopes, body, common, answer, chat }) {
  const scope = await az.scope(principal); // throws: the connection is refused
  const plan = wasm({ op: "auth_plan", scopes, body, auth: { scope }, ...common });
  if (plan.err) throw new Error(plan.err);
  const calls = [];
  for (const a of plan.asked) {
    const request_id = crypto.randomUUID();
    calls.push({ request_id, ...a, ...(await az.check(request_id, principal, a.action, { kind: a.kind, subject: a.subject, id: a.id })) });
  }
  let results = null, text;
  const answering = calls.find((c) => c.action === "memory_answer" && c.allow);
  if (answer && answering) {
    // Which notes may be offered to the model: ask about the candidates, then build the prompt from the allowed ones only.
    const cand = wasm({ op: "answer_prepare", question: answer.question, auth: { scope, candidates: true }, ...common });
    if (!cand.err) {
      results = await az.filter(answering.request_id, principal, "memory_answer", cand.candidates.map((c) => ({ id: c.id, kind: c.kind, subject: c.subject })));
      const prep = wasm({ op: "answer_prepare", question: answer.question, auth: { scope, results }, ...common });
      if (!prep.err && prep.notes > 0) text = await chat(prep.messages);
    }
  }
  const out = wasm({ scopes, body, auth: { scope, calls, results }, ...common, ...(text !== undefined ? { chat: text } : {}) });
  for (const s of out.settled ?? []) await az.settle(s.request_id, s.effect);
  return { out, chat: text };
}

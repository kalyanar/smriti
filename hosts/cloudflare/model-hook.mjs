// The model call hook (docs/MODEL-HOOK.md): an add-on may rewrite what is about to be sent to a model, and rewrite the reply
// before Smriti reads it. None is installed here: every call goes out and comes back unchanged.
//
// An add-on is its own Worker entry that installs a hook and re-exports the Worker:
//   import { setModelHook } from "./model-hook.mjs";
//   setModelHook({ beforeModel({ role, request, env, storage }) { return { request, context }; }, afterModel(reply, context) { return reply; } });
//   export { default, SmritiStore, OauthKv } from "./worker.mjs";
// `role` is "chat" (request: the message list), "embed" (a list of texts) or "rerank" ({query, texts}). Both methods may be async.
// The hook fails closed: when it throws, nothing is sent and the call counts as a failed model call.
let installed = null;
export function setModelHook(hook) { installed = hook; }

const count = (role, r) => (role === "embed" ? r.length : role === "rerank" ? r.texts.length : null);

/// `send(request)` through the hook: `at` is what the hook is told about the store (`storage`).
export async function modelCall(env, at, role, request, send) {
  if (!installed) return send(request);
  const out = await installed.beforeModel({ role, request: structuredClone(request), env, ...at });
  if (!out?.request || (role !== "chat" && count(role, out.request) !== count(role, request))) throw new Error("the model hook changed the shape of the request");
  const reply = await send(out.request);
  return role === "chat" && typeof reply === "string" && reply && installed.afterModel ? installed.afterModel(reply, out.context) : reply;
}

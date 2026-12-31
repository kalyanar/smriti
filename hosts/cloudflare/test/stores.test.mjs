// Which store a call is routed to (stores.mjs): only a caller with the static API token may name one.
import test from "node:test";
import assert from "node:assert/strict";
import { storeOf, STORE_HEADER, DEFAULT_STORE } from "../stores.mjs";
import { hooksOf } from "../hooks.mjs";

const h = (v) => new Headers(v === undefined ? {} : { [STORE_HEADER]: v });

test("a trusted caller names its store; the object name cannot collide with the default store", () => {
  assert.deepEqual(storeOf(h("acme"), true), { name: "s:acme", store: "acme" });
  assert.deepEqual(storeOf(h("owner"), true), { name: "s:owner", store: "owner" }); // not the default object
  assert.deepEqual(storeOf(h(), true), { name: DEFAULT_STORE, store: DEFAULT_STORE });
});
test("a forged store header from a caller that is not trusted is ignored (OAuth and everyone else get the default store)", () => {
  assert.deepEqual(storeOf(h("acme"), false), { name: DEFAULT_STORE, store: DEFAULT_STORE });
});
test("a malformed store name is refused, not coerced", () => {
  for (const bad of ["", "A", "a/b", "a b", "../x", "x".repeat(65), "-x"]) assert.ok(storeOf(h(bad), true).error, JSON.stringify(bad));
});
test("a hook url with {store} calls back the store's own owner", async () => {
  const seen = [];
  const env = { SMRITI_HOOKS: JSON.stringify([{ id: "tb", url: "https://gw.example/t/{store}/smriti/hook" }]), SMRITI_HOOK_TOKEN_TB: "x" };
  const real = globalThis.fetch;
  globalThis.fetch = async (url) => { seen.push(String(url)); return new Response("{}"); };
  try {
    await hooksOf(env, "acme")[0].post("/before", {});
    await hooksOf(env, "beta")[0].post("/before", {});
    await hooksOf(env)[0].post("/before", {});
  } finally { globalThis.fetch = real; }
  assert.deepEqual(seen, ["https://gw.example/t/acme/smriti/hook/before", "https://gw.example/t/beta/smriti/hook/before", "https://gw.example/t/owner/smriti/hook/before"]);
});

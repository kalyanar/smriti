// The delete notification (docs/DELETE-WEBHOOK.md): tells a URL you configure which notes were deleted.
// Off unless SMRITI_DELETE_WEBHOOK_URL (or DELETE_WEBHOOK_URL) is set; then nothing here runs on a store that has nothing to report.
//
// The wasm builds the events (one copy of the body); this sends them. At-least-once and best-effort: a delete never waits for the
// endpoint (the send runs in ctx.waitUntil), each event gets 1 try + 3 retries with backoff, and an event that still fails is kept in the
// wasm's outbox (smr_webhook_outbox: 1 row, at most 1,000 events, the oldest dropped and counted) and tried again on a later request.
// There is no alarm and no timer: an idle store is never woken for this.

const enc = new TextEncoder();

/// `{url, secret}` or null when no URL is configured. The secret is optional; without it requests are unsigned.
export function webhookConfig(env) {
  const url = String(env.SMRITI_DELETE_WEBHOOK_URL || env.DELETE_WEBHOOK_URL || "").trim();
  if (!url) return null;
  if (!/^https?:\/\//i.test(url)) { console.log("delete webhook: the URL must start with http:// or https://; it is ignored"); return null; }
  const service = String(env.SMRITI_DELETE_WEBHOOK_SERVICE || "").trim();
  const bound = service && typeof env[service]?.fetch === "function" ? env[service] : null;
  return { url, secret: String(env.SMRITI_DELETE_WEBHOOK_SECRET || env.DELETE_WEBHOOK_SECRET || ""), ...(bound ? { binding: bound } : {}) };
}

/// The URL for one store: `{store}` in the configured URL becomes the store's name (stores.mjs), as in a hook's url, so one deployment
/// with many stores tells each store's own owner. Null when the URL names `{store}` and the store is not known yet.
export function urlFor(cfg, store) {
  if (!cfg.url.includes("{store}")) return cfg.url;
  return store ? cfg.url.replaceAll("{store}", encodeURIComponent(store)) : null;
}

/// `sha256=<hex HMAC-SHA256 of the raw body with the secret>`
export async function signature(secret, body) {
  const key = await crypto.subtle.importKey("raw", enc.encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const mac = new Uint8Array(await crypto.subtle.sign("HMAC", key, enc.encode(body)));
  return "sha256=" + [...mac].map((b) => b.toString(16).padStart(2, "0")).join("");
}

/// One POST of the exact body; true on any 2xx.
export async function post(cfg, body, { fetchFn = fetch, timeoutMs = 10000, store = "" } = {}) {
  const url = urlFor(cfg, store);
  if (!url) { console.log("delete webhook: the URL names {store} but the store is not known; the event is kept"); return false; }
  try {
    const headers = { "content-type": "application/json" };
    if (cfg.secret) headers["x-smriti-signature"] = await signature(cfg.secret, body);
    // With a service binding (SMRITI_DELETE_WEBHOOK_SERVICE) the call goes through it: needed when the receiver is another Worker on the same zone.
    const send = cfg.binding ? (u, i) => cfg.binding.fetch(u, i) : fetchFn;
    const r = await send(url, { method: "POST", headers, body, signal: AbortSignal.timeout(timeoutMs), redirect: "manual" });
    const ok = r.status >= 200 && r.status < 300;
    if (!ok) console.log(`delete webhook: receiver answered ${r.status}`);
    return ok;
  } catch (e) {
    console.log(`delete webhook: post failed: ${e?.message || e}`);
    return false;
  }
}

/// The sender for one store. `wasm(obj)` calls the object's wasm (sync or a promise); `waitUntil(promise)` is ctx.waitUntil.
export function makeRelay({ env, wasm, waitUntil, fetchFn = fetch, now = Date.now, sleep = (ms) => new Promise((r) => setTimeout(r, ms)), delays = [500, 2000, 8000], retryGapMs = 30000 }) {
  const cfg = webhookConfig(env);
  const st = { checked: false, pending: false, next: 0, busy: false, store: "" };
  const send = (body) => post(cfg, body, { fetchFn, store: st.store });
  const park = async (e) => {
    try {
      const r = await wasm({ op: "webhook_put", id: e.id, body: e.body });
      if (r.err) throw new Error(r.err);
      st.pending = true; st.next = now() + retryGapMs;
    } catch (err) { console.log(`delete webhook: could not keep event ${e.id}: ${err?.message || err}`); }
  };
  async function attempt(e) {
    for (let i = 0; ; i++) {
      if (await send(e.body)) return true;
      if (i >= delays.length) return false;
      await sleep(delays[i]);
    }
  }
  async function sendAll(events) {
    let down = !urlFor(cfg, st.store); // once one event has used up its tries the endpoint is down: the rest go straight to the outbox
    for (const e of events) {
      if (!down && (await attempt(e))) { console.log(`delete webhook: sent event ${e.id}`); continue; }
      down = true;
      console.log(`delete webhook: event ${e.id} not delivered, kept for a later try`);
      await park(e);
    }
  }
  async function drain() {
    st.busy = true;
    try {
      const r = await wasm({ op: "webhook_due", limit: 20 });
      if (r.err) { console.log(`delete webhook: outbox read failed: ${r.err}`); return; }
      let waiting = r.waiting;
      for (const p of r.items) {
        if (await send(p.body)) {
          const s = await wasm({ op: "webhook_sent", queued_ms: p.queued_ms, id: p.id });
          waiting = s.waiting;
        } else {
          await wasm({ op: "webhook_failed", queued_ms: p.queued_ms, id: p.id, tries: p.tries });
          break;
        }
      }
      st.pending = !!waiting;
      st.next = now() + retryGapMs;
    } catch (e) {
      console.log(`delete webhook: outbox retry failed: ${e?.message || e}`);
    } finally {
      st.checked = true; st.busy = false;
    }
  }
  return {
    configured: !!cfg,
    /// The name of the store this object holds (an object holds one store); `{store}` in the URL becomes it.
    setStore(name) { if (name) st.store = String(name); },
    /// Asked at the start of a request: sends what waited in the outbox when its time has come. The first request after the store
    /// woke asks once (one read) whether anything waits; later requests do nothing unless an event is known to wait.
    before() {
      if (!cfg || st.busy) return;
      if (!st.checked || (st.pending && now() >= st.next)) waitUntil(drain());
    },
    /// Given the wasm's reply to a call: sends the events of what it deleted, without making the call wait.
    after(out) {
      if (cfg && out?.webhook?.length) { console.log(`delete webhook: ${out.webhook.length} event(s) to send`); waitUntil(sendAll(out.webhook)); }
    },
    state: () => ({ ...st }),
  };
}

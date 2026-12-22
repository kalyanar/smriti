// A tiny remote hook for Smriti: logs every call as one JSON line, masks e-mail addresses on the way in, and refuses forgetting.
//   node log-hook.mjs [port]            port defaults to 8797; LOG_FILE=hook.log also appends each line to that file
//   NAME=guard DENY=memory_forget node log-hook.mjs 8798     a second copy with its own name and deny list (DENY= denies nothing)
// Smriti side: SMRITI_HOOKS='[{"id":"log","kind":"hook","url":"http://127.0.0.1:8797"}]'
// It implements /before, /after, /done and /error (docs/HOOKS.md). Nothing here keeps state.
import http from "node:http";
import fs from "node:fs";

const port = Number(process.argv[2] || process.env.PORT || 8797);
const NAME = process.env.NAME || "log";                        // shown in each line (run two copies to see two hooks)
const DENY = new Set((process.env.DENY ?? "memory_forget").split(",").filter(Boolean)); // the deny rule: these operations are refused
const EMAIL = /[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+/g;
const mask = (s) => (typeof s === "string" ? s.replace(EMAIL, "[email]") : s);

function log(path, b, extra) {
  const line = JSON.stringify({ hook: NAME, stage: path, request_id: b.request_id, principal: b.principal, client: b.client, op: typeof b.op === "string" ? b.op : b.op?.name, ...extra });
  console.log(line);
  if (process.env.LOG_FILE) fs.appendFileSync(process.env.LOG_FILE, line + "\n");
}

const routes = {
  "/before": (b) => {
    if (DENY.has(b.op.name)) { log("before", b, { verdict: "deny" }); return { verdict: "deny", reason: `${b.op.name} is not allowed here` }; }
    const args = { ...b.op.args };
    if (typeof args.text === "string") args.text = mask(args.text);
    if (Array.isArray(args.notes)) args.notes = args.notes.map((n) => ({ ...n, text: mask(n.text) }));
    log("before", b, { verdict: "allow", masked: JSON.stringify(args) !== JSON.stringify(b.op.args), args });
    return { verdict: "allow", args };                           // args replaces the call's arguments
  },
  "/after": (b) => { log("after", b, { notes: b.output.notes.map((n) => n.key) }); return { notes: b.output.notes.map(({ key, text }) => ({ key, text })) }; },
  "/done": (b) => { log("done", b, { outcome: b.outcome }); return {}; },
  "/error": (b) => { log("error", b, { error: b.error }); return {}; },
};

http.createServer((req, res) => {
  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", () => {
    const h = routes[req.url];
    if (req.method !== "POST" || !h) { res.writeHead(404).end(); return; }
    res.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(h(JSON.parse(body))));
  });
}).listen(port, "127.0.0.1", () => console.error(`log-hook on 127.0.0.1:${port}`));

// A tiny access-control hook for Smriti, written on the plain hook endpoints: a call may only see notes about "ana", and nobody may
// store a note of kind "secret".
//   node access.mjs [port]      port defaults to 8799
// Smriti side: SMRITI_HOOKS='[{"id":"access","url":"http://127.0.0.1:8799"}]'   (docs/HOOKS.md)
import http from "node:http";

const port = Number(process.argv[2] || 8799);
const routes = {
  // before: narrow the scope (what the call may see at all) and deny a kind
  "/before": (b) => b.op.targets.some((t) => t.kind === "secret")
    ? { verdict: "deny", reason: "secrets are not for this client" }
    : { verdict: "allow", scope: { subjects: ["ana"] } },
  // after: keep only the notes of the allowed subject (a second line of defence; the scope above already limits the read)
  "/after": (b) => ({ notes: b.output.notes.filter((n) => n.subject === "ana") }),
  // done: the call is over, with outcome "effect" or "no_effect"
  "/done": (b) => { console.log(JSON.stringify(b)); return {}; },
};
http.createServer((req, res) => {
  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", () => {
    const h = routes[req.url];
    if (req.method !== "POST" || !h) { res.writeHead(404).end(); return; }
    res.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(h(JSON.parse(body))));
  });
}).listen(port, "127.0.0.1");

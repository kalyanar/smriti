// A tiny remote authorizer for Smriti: a connection may only see notes about "ana", and nobody may store a note of kind "secret".
//   node authorizer.mjs [port]      port defaults to 8799
// Smriti side: SMRITI_HOOKS='[{"id":"authz","kind":"authorizer","url":"http://127.0.0.1:8799"}]'   (docs/AUTHORIZER.md)
import http from "node:http";

const port = Number(process.argv[2] || 8799);
const routes = {
  "/scope": () => ({ subjects: ["ana"] }),                                        // what this connection may see at all
  "/check": (b) => b.target.kind === "secret" ? { decision: "deny", reason: "secrets are not for this client" } : { decision: "allow" },
  "/filter": (b) => ({ allow: b.targets.map((t) => t.id) }),                      // which notes memory_answer may use
  "/settle": (b) => { console.log(JSON.stringify(b)); return {}; },               // the call is over: effect or no_effect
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

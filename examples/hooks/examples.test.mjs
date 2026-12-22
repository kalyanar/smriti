// Tests for the example services, against a real `smriti` program. No packages needed (Node 20+).
//   SMRITI=/path/to/smriti node --test examples/hooks/        (SMRITI defaults to `smriti` on PATH)
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import net from "node:net";

const here = dirname(fileURLToPath(import.meta.url));
const SMRITI = process.env.SMRITI || "smriti";
const children = [];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function freePort() {
  return new Promise((res) => { const s = net.createServer().listen(0, "127.0.0.1", () => { const p = s.address().port; s.close(() => res(p)); }); });
}
function start(cmd, args, env = {}) {
  const c = spawn(cmd, args, { env: { ...process.env, ...env }, stdio: ["ignore", "pipe", "pipe"] });
  c.out = ""; c.stdout.on("data", (d) => (c.out += d)); c.stderr.on("data", (d) => (c.out += d));
  children.push(c);
  return c;
}
async function waitFor(fn, what) {
  for (let i = 0; i < 60; i++) { try { if (await fn()) return; } catch {} await sleep(100); }
  throw new Error("timed out waiting for " + what);
}
async function service(script, env = {}) {   // a hook service from this directory
  const port = await freePort();
  const c = start("node", [join(here, script), String(port)], env);
  await waitFor(async () => (await fetch(`http://127.0.0.1:${port}/x`, { method: "POST" })).status === 404, script);
  return { port, url: `http://127.0.0.1:${port}`, proc: c };
}
async function smriti(hooks, extra = []) {      // smriti serve with a hooks list; returns a tool caller
  const dir = mkdtempSync(join(tmpdir(), "smriti-ex-"));
  const file = join(dir, "hooks.json"), db = join(dir, "t.db"), port = await freePort();
  writeFileSync(file, JSON.stringify(hooks));
  start(SMRITI, ["serve", "--db", db, "--addr", `127.0.0.1:${port}`, "--hooks", file, ...extra]);
  await waitFor(async () => existsSync(db + ".token") && (await fetch(`http://127.0.0.1:${port}/health`)).ok, "smriti serve");
  const token = readFileSync(db + ".token", "utf8").trim();
  let id = 0;
  return async (name, args, headers = {}) => {
    const r = await fetch(`http://127.0.0.1:${port}/mcp`, { method: "POST",
      headers: { "content-type": "application/json", accept: "application/json, text/event-stream", authorization: `Bearer ${token}`, ...headers },
      body: JSON.stringify({ jsonrpc: "2.0", id: ++id, method: "tools/call", params: { name, arguments: args } }) });
    const text = await r.text();
    return JSON.parse(/^data: (.*)$/m.exec(text)?.[1] ?? text).result;
  };
}
test.after(() => children.forEach((c) => c.kill()));

test("remote hook: masks e-mail on the way in, refuses forget, logs the client label", async () => {
  const hook = await service("log-hook.mjs");
  const call = await smriti([{ id: "log", url: hook.url }]);
  const r = await call("memory_remember", { text: "Write to meera.k@example.com", subject: "meera" }, { "x-smriti-client": "agent-a" });
  assert.equal(r.isError, false);
  const found = await call("memory_search", { query: "Write" });
  assert.match(found.structuredContent.hits[0].text, /\[email\]/);
  assert.doesNotMatch(found.structuredContent.hits[0].text, /example\.com/);
  const gone = await call("memory_forget", { key: r.structuredContent.key });
  assert.equal(gone.isError, true);
  assert.match(gone.content[0].text, /Not allowed: memory_forget is not allowed here/);
  const lines = hook.proc.out.split("\n").filter((l) => l.startsWith("{")).map((l) => JSON.parse(l));
  assert.ok(lines.some((l) => l.stage === "before" && l.op === "memory_remember" && l.client === "agent-a"), "client label reaches the hook");
  assert.ok(lines.some((l) => l.stage === "done" && l.outcome === "effect"));
  assert.ok(lines.some((l) => l.stage === "before" && l.verdict === "deny"));
});

test("remote authorizer: scope limits subjects, check denies a kind", async () => {
  const authz = await service("authorizer.mjs");
  const call = await smriti([{ id: "authz", kind: "authorizer", url: authz.url }]);
  const ok = await call("memory_remember", { text: "Ana likes tea", subject: "ana" });
  assert.equal(ok.isError, false, JSON.stringify(ok));
  const other = await call("memory_remember", { text: "Bob likes coffee", subject: "bob" });
  assert.equal(other.isError, true, "outside the scope");
  const secret = await call("memory_remember", { text: "the code is 1234", subject: "ana", kind: "secret" });
  assert.equal(secret.isError, true);
  assert.match(secret.content[0].text, /secrets are not for this client/);
  const found = await call("memory_search", { query: "likes" });
  assert.equal(found.structuredContent.hits.length, 1);
  assert.ok(authz.proc.out.includes("no_effect") || authz.proc.out.includes("effect"), "settle was called");
});

test("per-agent identity: one process per agent with --principal", async () => {
  const hook = await service("log-hook.mjs");
  const a = await smriti([{ id: "log", url: hook.url }], ["--principal", "agent-a"]);
  await a("memory_remember", { text: "from a" });
  const b = await smriti([{ id: "log", url: hook.url }], ["--principal", "agent-b"]);
  await b("memory_remember", { text: "from b" });
  const lines = hook.proc.out.split("\n").filter((l) => l.startsWith("{")).map((l) => JSON.parse(l));
  const who = new Set(lines.filter((l) => l.stage === "before").map((l) => l.principal));
  assert.deepEqual([...who].sort(), ["agent-a", "agent-b"]);
});

test("a renamed client header is read, the default is not", async () => {
  const hook = await service("log-hook.mjs");
  const call = await smriti([{ id: "log", url: hook.url }], ["--client-header", "x-acme-agent"]);
  await call("memory_search", { query: "z" }, { "x-acme-agent": "named", "x-smriti-client": "ignored" });
  const lines = hook.proc.out.split("\n").filter((l) => l.startsWith("{")).map((l) => JSON.parse(l));
  assert.ok(lines.some((l) => l.stage === "before" && l.client === "named"));
  assert.ok(!lines.some((l) => l.client === "ignored"));
});

test("examples/quickstart.sh (the README quick start) passes for serve and stdio", async () => {
  const dir = mkdtempSync(join(tmpdir(), "smriti-qs-"));
  const port = await freePort();
  const c = spawn("sh", [join(here, "..", "quickstart.sh")], { cwd: dir, env: { ...process.env, SMRITI, ADDR: `127.0.0.1:${port}` } });
  let out = ""; c.stdout.on("data", (d) => (out += d)); c.stderr.on("data", (d) => (out += d));
  const code = await new Promise((r) => c.on("close", r));
  assert.equal(code, 0, out);
  assert.match(out, /quickstart ok/);
});

// The JSON in docs/CLIENTS.md is real: take its first stdio and HTTP blocks, fill in the placeholders, and use them.
function jsonBlocks(file) {
  return [...readFileSync(join(here, "..", "..", "docs", file), "utf8").matchAll(/```json\n([\s\S]*?)```/g)].map((m) => JSON.parse(m[1]));
}
test("docs/CLIENTS.md: the stdio config starts a working server", async () => {
  const cfg = jsonBlocks("CLIENTS.md").find((b) => b.mcpServers?.smriti?.command).mcpServers.smriti;
  const db = join(mkdtempSync(join(tmpdir(), "smriti-cfg-")), "smriti.db");
  const args = cfg.args.map((a) => (a === "/path/to/smriti.db" ? db : a));
  const c = spawn(SMRITI, args, { stdio: ["pipe", "pipe", "ignore"] });
  children.push(c);
  c.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" }) + "\n");
  const line = await new Promise((r) => c.stdout.once("data", (d) => r(String(d))));
  assert.equal(cfg.command, "smriti");
  assert.equal(JSON.parse(line).result.tools.length, 14);
});
test("docs/CLIENTS.md: the HTTP config's url and header work", async () => {
  const cfg = jsonBlocks("CLIENTS.md").find((b) => b.mcpServers?.smriti?.url && b.mcpServers.smriti.headers).mcpServers.smriti;
  const dir = mkdtempSync(join(tmpdir(), "smriti-cfg-")), db = join(dir, "smriti.db");
  start(SMRITI, ["serve", "--db", db]);                      // default address, as the config says
  await waitFor(async () => existsSync(db + ".token") && (await fetch("http://127.0.0.1:8787/health")).ok, "smriti serve");
  const headers = { ...cfg.headers, Authorization: cfg.headers.Authorization.replace("YOUR_TOKEN", readFileSync(db + ".token", "utf8").trim()),
    "content-type": "application/json", accept: "application/json, text/event-stream" };
  const r = await fetch(cfg.url, { method: "POST", headers, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" }) });
  const text = await r.text();
  assert.equal(JSON.parse(/^data: (.*)$/m.exec(text)?.[1] ?? text).result.tools.length, 14);
});

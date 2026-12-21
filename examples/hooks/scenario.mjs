// Drives the sample run in examples/hooks/sample-run.md: remember (with an e-mail), search, item, answer, forget (denied) over MCP.
//   node scenario.mjs http://127.0.0.1:8787/mcp TOKEN
const [url, token] = process.argv.slice(2);
let id = 0;
async function tool(name, args) {
  const r = await fetch(url, { method: "POST", headers: { "content-type": "application/json", accept: "application/json, text/event-stream", authorization: `Bearer ${token}` },
    body: JSON.stringify({ jsonrpc: "2.0", id: ++id, method: "tools/call", params: { name, arguments: args } }) });
  const text = await r.text();
  const m = /^data: (.*)$/m.exec(text);
  const res = JSON.parse(m ? m[1] : text).result;
  console.log(`${name} ->`, res.isError ? "ERROR " + res.content[0].text : JSON.stringify(res.structuredContent ?? res.content[0].text).slice(0, 300));
  return res;
}
const rem = await tool("memory_remember", { text: "Meera's contact is meera.k@example.com; she prefers morning calls.", subject: "meera" });
const key = rem.structuredContent?.key;
await tool("memory_search", { query: "morning calls" });
await tool("memory_item", { key });
await tool("memory_answer", { question: "When does Meera prefer calls?" });
await tool("memory_forget", { key });
await tool("memory_item", { key });

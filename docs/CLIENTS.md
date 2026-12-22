# Connecting agents

Any MCP client works. There are three ways in; pick by what your agent supports.

| Way | Use when | Needs |
|---|---|---|
| **stdio**: the agent starts `smriti stdio` itself | Desktop agents on the same machine | `smriti` on the PATH (or its full path); no port, no token |
| **HTTP, bearer token**: `smriti serve` | Agents that take a URL and headers, same machine | `smriti serve` running; the token in `<db>.token` |
| **HTTP, OAuth**: your Cloudflare Worker | Hosted agents (ChatGPT) and other machines | `./deploy.sh` (README, "Deploy to Cloudflare") |

Replace `/path/to/smriti.db` with a real file (`~/.smriti/smriti.db` is the default store, but JSON configs do not expand `~`, so write the full path).
A path that does not exist yet is created on first use.

## Generic MCP JSON, stdio

This is the shape most clients read (`mcpServers` in `claude_desktop_config.json`, `.cursor/mcp.json`, and others):

```json
{
  "mcpServers": {
    "smriti": {
      "command": "smriti",
      "args": ["stdio", "--db", "/path/to/smriti.db"]
    }
  }
}
```

To tell this agent apart from others in your hooks, give it its own name: `"args": ["stdio", "--db", "/path/to/smriti.db", "--principal", "cursor"]`
(see [HOOKS.md](HOOKS.md), "Telling agents apart"). Add `"--ollama"` for meaning search and answers with a local Ollama.

## Generic MCP JSON, HTTP

Start the server (`smriti serve --db /path/to/smriti.db`), read the token from `/path/to/smriti.db.token`, then:

```json
{
  "mcpServers": {
    "smriti": {
      "type": "http",
      "url": "http://127.0.0.1:8787/mcp",
      "headers": { "Authorization": "Bearer YOUR_TOKEN" }
    }
  }
}
```

Add `"x-smriti-client": "my-agent"` to `headers` to label the agent for hooks (a label, not proof of identity; the name is configurable, see README "Header names").
Some clients call the field `serverUrl` or `httpUrl` instead of `url`, or want `"type": "streamable-http"`; the URL and the bearer header are what matter.

## Claude Code

```sh
claude mcp add --transport http smriti http://127.0.0.1:8787/mcp --header "Authorization: Bearer $(cat /path/to/smriti.db.token)"
claude mcp add smriti -- smriti stdio --db /path/to/smriti.db        # or let it start the program
```

For a Worker: `claude mcp add --transport http smriti https://smriti.<you>.workers.dev/mcp`, then sign in when asked.

## Claude Desktop

Edit `claude_desktop_config.json` (Settings, Developer, Edit Config) and use the stdio JSON above. Restart the app.

## Cursor

Put the stdio JSON, or this HTTP form, in `.cursor/mcp.json` (one project) or `~/.cursor/mcp.json` (all projects):

```json
{ "mcpServers": { "smriti": { "url": "http://127.0.0.1:8787/mcp", "headers": { "Authorization": "Bearer YOUR_TOKEN" } } } }
```

## ChatGPT and other hosted agents

They cannot reach your laptop. Deploy your own Worker (`./deploy.sh`) and add `https://smriti.<you>.workers.dev/mcp` as a connector. The app opens a sign-in
page on your Worker; type your owner key once. A script that cannot do OAuth sends the static API token (`./deploy.sh --api-token`) as a bearer.

## Your own agent

With the official MCP SDKs, connect to the URL with an `Authorization` header (see [examples/remember_and_search.py](../examples/remember_and_search.py)),
or start `smriti stdio` as a subprocess. Without an SDK, one JSON-RPC message per line on stdin is enough (README, "Quick start").
Tell the agent to search before answering about your past and to remember durable facts: the server's `instructions` already say so.

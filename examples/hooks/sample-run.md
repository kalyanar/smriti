# Sample run: a logging hook, a redaction and a deny rule

Two copies of `examples/hooks/log-hook.mjs` listen as hooks, in this order: `log` (port 8797, denies nothing) and `guard` (port 8798,
denies `memory_forget`). Both mask e-mail addresses in what is stored. `scenario.mjs` then calls five tools over MCP. The data is made up.

```
NAME=log   DENY=  node examples/hooks/log-hook.mjs 8797 &
NAME=guard        node examples/hooks/log-hook.mjs 8798 &
```

## Cloudflare Worker (`wrangler dev --local`)

```
SMRITI_HOOKS='[{"id":"log","kind":"hook","url":"http://127.0.0.1:8797"},{"id":"guard","kind":"hook","url":"http://127.0.0.1:8798"}]'
npx wrangler dev --local -c wrangler.local.toml --var "SMRITI_HOOKS:$SMRITI_HOOKS" SMRITI_API_TOKEN:... SMRITI_OWNER_SECRET:...
node examples/hooks/scenario.mjs http://127.0.0.1:8799/mcp <token>
```

What the caller saw:

```
memory_remember -> stored:true                       (text sent: "Meera's contact is meera.k@example.com; she prefers morning calls.")
memory_search   -> 1 hit, text "Meera's contact is [email]; she prefers morning calls."
memory_item     -> same text: the stored note holds [email], the address was never written
memory_answer   -> ERROR No chat model is set ...    (no model in this run; the hooks still ran, see the log)
memory_forget   -> ERROR Not allowed: memory_forget is not allowed here
memory_item     -> the note is still there
```

The hook log for the remember and the denied forget (`request_id` cut to 8 characters; each line is what the hook wrote):

```
{"hook": "log", "stage": "before", "request_id": "5bf4c876", "op": "memory_remember", "verdict": "allow", "masked": true, "args": {"subject": "meera", "text": "Meera's contact is [email]; she prefers morning calls."}}
{"hook": "guard", "stage": "before", "request_id": "5bf4c876", "op": "memory_remember", "verdict": "allow", "masked": false, "args": {"subject": "meera", "text": "Meera's contact is [email]; she prefers morning calls."}}
{"hook": "log", "stage": "done", "request_id": "5bf4c876", "op": "memory_remember", "outcome": "effect"}
{"hook": "guard", "stage": "done", "request_id": "5bf4c876", "op": "memory_remember", "outcome": "effect"}
{"hook": "log", "stage": "before", "request_id": "fde8af8c", "op": "memory_forget", "verdict": "allow", "masked": false, "args": {"key": "n/1a29982357f-73d568ccf276"}}
{"hook": "guard", "stage": "before", "request_id": "fde8af8c", "op": "memory_forget", "verdict": "deny"}
{"hook": "log", "stage": "done", "request_id": "fde8af8c", "op": "memory_forget", "outcome": "no_effect"}
```

Read it so: `log` masked the address in `before` (`masked:true`), `guard` then saw the masked text. `guard` answered `deny` for the forget,
so the call never ran, and `log`, which had already allowed it, was told `done` with `no_effect` (the denier is not told). The answer call
failed for want of a model after both hooks had allowed it: each got `error`, then `done` with `no_effect`.
Reads also got `/after` (each hook could have removed notes there).

## Local server (`smriti serve --hooks FILE`)

```
hooks-local.json:  [ {"id":"log","url":"http://127.0.0.1:8797"}, {"id":"guard","url":"http://127.0.0.1:8798"}, "audit" ]
SMRITI_TOKEN=... smriti serve --db run/local.db --addr 127.0.0.1:8796 --hooks hooks-local.json
node examples/hooks/scenario.mjs http://127.0.0.1:8796/mcp <token>
```

The replies were the same as above (same masked text, same denial, same missing-model error). The hook log for the same two calls:

```
{"hook": "log", "stage": "before", "request_id": "9a033491", "op": "memory_remember", "verdict": "allow", "masked": true, "args": {"subject": "meera", "text": "Meera's contact is [email]; she prefers morning calls."}}
{"hook": "guard", "stage": "before", "request_id": "9a033491", "op": "memory_remember", "verdict": "allow", "masked": false, "args": {"subject": "meera", "text": "Meera's contact is [email]; she prefers morning calls."}}
{"hook": "log", "stage": "done", "request_id": "9a033491", "op": "memory_remember", "outcome": "effect"}
{"hook": "guard", "stage": "done", "request_id": "9a033491", "op": "memory_remember", "outcome": "effect"}
{"hook": "log", "stage": "before", "request_id": "837e6a9b", "op": "memory_forget", "verdict": "allow", "masked": false, "args": {"key": "n/1a299812dc4-99ea33a68f65"}}
{"hook": "guard", "stage": "before", "request_id": "837e6a9b", "op": "memory_forget", "verdict": "deny"}
{"hook": "log", "stage": "done", "request_id": "837e6a9b", "op": "memory_forget", "outcome": "no_effect"}
```

The built-in `audit` hook wrote one row in the store's own transaction, for the write that happened and none for the refused forget:

```
select * from smr_hook_audit;   9a033491|memory_remember|local|note/meera|1797871709
```

Not shown: `memory_answer` with a model (none was set; the stage order is the same, with `done(effect)` after a good answer).

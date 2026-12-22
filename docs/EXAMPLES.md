# Examples

Every command and output below was run against a local `smriti serve` with no model set (keyword search), on synthetic
data from [`examples/`](../examples). Output is trimmed. With `--ollama` (or the `SMRITI_*` model settings) search also
works by meaning and `memory_answer` writes cited answers; nothing else changes.

Start a store to try them on:

```sh
smriti serve --db demo.db        # http://127.0.0.1:8787/mcp, token in demo.db.token
```

## 1. Connect an agent

**Claude Code**

```sh
claude mcp add --transport http smriti http://127.0.0.1:8787/mcp --header "Authorization: Bearer $(cat demo.db.token)"
```

**Claude Desktop, Cursor, or any client that starts a program** (`claude_desktop_config.json`, `.cursor/mcp.json`). The client
starts `smriti stdio` itself, so there is no port and no token:

```json
{ "mcpServers": { "smriti": { "command": "smriti", "args": ["stdio", "--db", "/path/to/smriti.db"] } } }
```

**ChatGPT and other apps that take a URL.** Deploy your own Worker (`./deploy.sh`), then add
`https://smriti.<you>.workers.dev/mcp` as a connector. The app signs you in with OAuth on your Worker and asks for your
owner key once. A script that cannot do OAuth uses the static API token (`--api-token`) as a bearer.

**Any other client over stdio.** Try it by hand:

```sh
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"homestay"}}}' \
  | smriti stdio --db demo.db
```
```
{"id":1,"jsonrpc":"2.0","result":{"capabilities":{"tools":{"listChanged":false}},"instructions":"Smriti is the person's own note store. ...
{"id":2,"jsonrpc":"2.0","result":{"content":[{"text":"{\"count\":2,\"hits\":[{\"at_ms\":1773338520000,\"key\":\"wa/b95ab1e2f9da/6\",\"kind\":\"chat_message\",\"text\":\"The homestay wants a 2000 rupee advance by 20 March.\", ...
```

## 2. What you say, and the tool it uses

You do not call tools yourself. Say it in plain language and your agent picks the tool.

| You say | The agent calls |
|---|---|
| "Remember that Meera prefers green tea over coffee." | `memory_remember` |
| "What did I say about tea?" / "Find my notes on the broadband bill." | `memory_search` |
| "Change that: Meera now prefers oolong." | `memory_update` (the old text becomes history, out of search) |
| "Forget the note about green tea." | `memory_forget` (the note and its history are destroyed) |
| "When is the broadband bill due?" | `memory_answer` (a cited answer; refuses numbers it cannot verify; needs a chat model) |
| "Who do I mention most?" / "Tell me about Meera." | `memory_people`, `memory_person`, `memory_pages` |
| "What facts do you know? Do any notes disagree?" | `memory_facts`, `memory_resolve` |
| "Import this WhatsApp chat." | `memory_import_chat` |
| "Export everything." / "Erase everything." | `memory_export` / `memory_erase` |

## 3. Raw MCP over HTTP with curl

```sh
URL=http://127.0.0.1:8787/mcp
TOKEN=$(cat demo.db.token)
rpc() { curl -s $URL -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -H 'Accept: application/json,text/event-stream' -d "$1"; echo; }
call() { rpc "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}"; }
```

**initialize, then list the tools**

```sh
rpc '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"1"}}}'
rpc '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
```
```
{"id":1,"jsonrpc":"2.0","result":{"capabilities":{"tools":{"listChanged":false}},"instructions":"Smriti is the person's own note store. ...","protocolVersion":"2025-06-18","serverInfo":{"name":"smriti", ...
tools: memory_search, memory_item, memory_export, memory_answer, memory_pages, memory_people, memory_facts, memory_import_chat, memory_resolve, memory_person, memory_remember, memory_update, memory_forget, memory_erase
```

The replies below show each call's `structuredContent` (the JSON result).

**memory_remember** (one note as `text`, or up to 100 as `notes`; `at` sets when it happened)

```sh
call memory_remember '{"text":"Meera prefers green tea over coffee"}'
```
```
{"key": "n/1a293b2aa34-3d06a7125696", "stored": true, "vector": false}
```

**memory_search**

```sh
call memory_search '{"query":"tea"}'
```
```
{"count": 1, "hits": [{"at_ms": 1797774289460, "key": "n/1a293b2aa34-3d06a7125696", "kind": "note", "score": 0.0909, "text": "Meera prefers green tea over coffee", "truncated": false}], "vector": "off"}
```

**memory_update** (the next version of a note; search finds only the new text)

```sh
call memory_update '{"key":"n/1a293b2aa34-3d06a7125696","text":"Meera now prefers oolong tea"}'
```
```
{"key": "n/1a293b2aa34-3d06a7125696:v2", "replaced": "n/1a293b2aa34-3d06a7125696"}
```

**memory_forget** (destroys the note and every version of it)

```sh
call memory_forget '{"key":"n/1a293b2aa34-3d06a7125696:v2"}'
```
```
{"forgotten": 2, "versions": 2}
```

**memory_answer** (a cited answer; with no chat model it says so and still stores and finds notes)

```sh
call memory_answer '{"question":"When is the broadband bill due?"}'
```
```
{"content": [{"text": "No chat model is set (SMRITI_CHAT_URL and SMRITI_CHAT_MODEL); memory_search works without one", "type": "text"}], "isError": true}
```

**memory_people, memory_person** (people the chat import found; `confirm`, `remove` or `merge` into another)

```sh
call memory_people '{}'
call memory_person '{"person":"Meera","action":"confirm"}'
```
```
{"count": 1, "people": [{"id": "p-meera", "name": "Meera", "status": "confirmed"}]}
{"content": [{"text": "Nothing to do: it is already so", "type": "text"}], "isError": true}
```

**memory_pages, memory_facts** (what the brain compiled; facts need a model, so it is empty here)

```sh
call memory_pages '{}'
call memory_facts '{}'
```
```
{"count": 4, "pages": [{"kind": "person", "slug": "person-meera", "title": "Meera"}, {"kind": "profile", "slug": "profile-person-meera", "title": "Meera: profile"}, ...
{"contradictions": [], "count": 0, "facts": []}
```

**memory_export** (pages of notes; `next` is where the next page starts)

```sh
call memory_export '{"limit":2}'
```
```
{"count": 2, "next": 4, "notes": [{"at_ms": 1797774289480, "key": "n/1a293b2aa48-f9d096affe21", "kind": "note", "state": "live", "text": "The broadband bill is due on the 5th of every month, about 899 rupees", ...}, ...]}
```

**memory_erase** (destroys everything; the phrase must match)

```sh
call memory_erase '{"confirm":"erase everything"}'
```
```
{"erased": true, "notes_destroyed": 9}
```

## 4. Import

### A WhatsApp chat

In WhatsApp: open the chat, More, Export chat, Without media. You get a `.txt` file. `examples/whatsapp-sample.txt` is a made-up one.
From the command line:

```sh
smriti import examples/whatsapp-sample.txt --db demo.db --chat Ravi     # --chat: the name you go by in the chat
smriti import examples/whatsapp-sample.txt --db demo.db --chat Ravi     # again
```
```
imported chat from examples/whatsapp-sample.txt: 8 found, 8 added, 0 skipped, 1 people to confirm
imported chat from examples/whatsapp-sample.txt: 8 found, 0 added, 8 skipped
```

Or through the tool, from an agent ("import this chat") or by hand. Sending the file again adds nothing, because each message's key is the
file's digest and its line:

```sh
call memory_import_chat "{\"text\":$(python3 -c "import json;print(json.dumps(open('examples/whatsapp-sample.txt').read()))"),\"me\":\"Ravi\"}"
```
```
{"added": 8, "messages": 8, "new_people": 1, "next_line": null}
{"added": 0, "messages": 8, "new_people": 0, "next_line": null}
```

A file whose dates could be day-first or month-first (`03/04/26`) asks which; answer with `--day-first` / `--month-first` on the command line, or
`date_order` (`day_first`, `month_first`) in the tool. A big chat comes back in parts: call again with `from_line` set to the `next_line` it returned.

### Notes from a file

`smriti import` also reads JSON lines in the `smriti export` format (`examples/notes.jsonl`): one note per line with `text`, and
optionally `key`, `kind` and `at_ms`. The same note is never added twice.

```sh
smriti import examples/notes.jsonl --db demo.db
```
```
imported notes from examples/notes.jsonl: 3 found, 3 added, 0 skipped
```

Import calls no model. If models are set when you next run `smriti serve`, the new notes are embedded and read in the background.

## 5. From a script (Python)

[`examples/remember_and_search.py`](../examples/remember_and_search.py) uses the MCP Python SDK (`pip install mcp`): it adds
notes, imports the sample chat twice, searches and asks a question.

```sh
smriti serve --db demo.db &
SMRITI_URL=http://127.0.0.1:8787/mcp SMRITI_TOKEN=$(cat demo.db.token) python examples/remember_and_search.py
```
```
remembered: 2 notes
chat import: 8 added; again: 0 added
hit: The homestay wants a 2000 rupee advance by 20 March.
hit: Paid the advance today.
hit: I booked the Nilgiri homestay for 2 nights, 6400 rupees in total.
answer: {"error": "No chat model is set (SMRITI_CHAT_URL and SMRITI_CHAT_MODEL); memory_search works without one"}
```

## 6. Export, back up, erase, restore

```sh
smriti export --db demo.db > notes.jsonl         # every note, one JSON line each
wc -l notes.jsonl
smriti erase --db demo.db --yes                  # destroys the store
smriti import notes.jsonl --db restored.db       # a new store with the same notes
smriti import notes.jsonl --db restored.db       # again: nothing added
```
```
9 notes.jsonl
imported notes from notes.jsonl: 9 found, 9 added, 0 skipped
imported notes from notes.jsonl: 9 found, 0 added, 9 skipped
```

Notes keep their keys and times. A note the export marks as replaced (an older version) is skipped; the live version comes back.
The brain's pages and facts are rebuilt from the notes by the next run with a model.

## 7. Hooks

Hooks are listeners that every call passes through; the reference is [HOOKS.md](HOOKS.md). A real run of these with its log is in
[examples/hooks/sample-run.md](../examples/hooks/sample-run.md).

### A logging hook (any host)

`examples/hooks/log-hook.mjs` is a 40-line Node server for `/before`, `/after`, `/done` and `/error`. It writes one JSON line per call,
masks e-mail addresses in what is stored, and refuses `memory_forget`.

```sh
node examples/hooks/log-hook.mjs 8797 &
echo '[{"id":"log","url":"http://127.0.0.1:8797"}]' > hooks.json
smriti serve --db demo.db --hooks hooks.json
node examples/hooks/scenario.mjs http://127.0.0.1:8787/mcp "$(cat demo.db.token)"
```
```
{"hook":"log","stage":"before","op":"memory_remember","verdict":"allow","masked":true,...}
{"hook":"log","stage":"done","op":"memory_remember","outcome":"effect"}
{"hook":"log","stage":"before","op":"memory_forget","verdict":"deny"}
```

On Cloudflare the same hook is `SMRITI_HOOKS='[{"id":"log","kind":"hook","url":"https://your-hook.example"}]'` (a Worker variable;
add the secret `SMRITI_HOOK_TOKEN_LOG` if the hook wants a bearer token).

### Redaction

Built in: put `"redact"` in the list. A note stored as `Meera is at meera.k@example.com, +1 415 555 0134` is kept as
`Meera is at [email], [phone]`; the original never reaches the store. In Rust:

```rust
let mut chain = Chain::new("me");
chain.push(&mut RedactWrites);
let (reply, after) = handle_hooked(&mut db, &env, &mut Access::open(Scopes::ALL), &mut chain, body, &mut models);
```

### A webhook when a note is remembered

Built in: `"notify:https://hooks.example/events"`. After each `memory_remember` that took effect, Smriti POSTs
`{"event":"notes_remembered","request_id":...,"principal":...,"notes":[{"kind":"note","subject":"meera"}]}` (never the text). A failed
post is ignored. In Rust: `NotifyOnRemember::new(url, |url, event| my_post(url, event))`.

### An audit row (Rust, in process)

`AuditRows` writes one row in the write's own transaction, so a refused or rolled-back write leaves none:

```rust
chain.push(&mut AuditRows);
// afterwards: SELECT request_id, op, principal, targets FROM smr_hook_audit;
```

Your own version is a hook with `in_txn`:

```rust
struct Count;
impl Hook for Count {
    fn ops(&self) -> OpSet { OpSet::only(&["writes"]) }
    fn in_txn(&mut self, _cx: &Ctx, op: &Op, db: &mut dyn Db) -> Result<(), String> {
        db.exec("CREATE TABLE IF NOT EXISTS my_counts(op TEXT)", &[]).map_err(|e| e.to_string())?;
        db.exec("INSERT INTO my_counts VALUES(?)", &[Sql::Text(op.name.clone())]).map_err(|e| e.to_string())?;
        Ok(())      // an Err here rolls the write back
    }
}
```

### Access control with plain hooks

A hook can limit who may see or change which notes: `before` narrows the scope and denies, `after` filters. In Rust:

```rust
struct OnlyAna;
impl Hook for OnlyAna {
    fn before(&mut self, _cx: &mut Ctx, op: &mut Op) -> Verdict {
        if op.targets.iter().any(|t| t.kind == "secret") {
            return Verdict::Deny("secrets are not for this client".into());
        }
        let ana = Scope { subjects: Some(vec!["ana".into()]), kinds: None };    // what this call may see at all
        op.scope = Some(match &op.scope { Some(c) => c.narrow(&ana), None => ana });
        Verdict::Allow
    }
    fn after(&mut self, _cx: &Ctx, out: &mut Output) {
        out.notes.retain(|n| n.subject == "ana");                                // per note, also for memory_answer
    }
}
chain.push(&mut OnlyAna);
```

Over HTTP (any language), run `examples/hooks/access.mjs` and list it as a plain hook:

```sh
node examples/hooks/access.mjs 8799 &
echo '[{"id":"access","url":"http://127.0.0.1:8799"}]' > hooks.json
smriti serve --db demo.db --hooks hooks.json
```
```
memory_remember {"text":"Ana likes tea","subject":"ana"}            -> stored
memory_remember {"text":"Bo likes jam","subject":"bo"}              -> Not allowed: this connection may not write a note of kind note for bo
memory_remember {"text":"x","subject":"ana","kind":"secret"}        -> Not allowed: secrets are not for this client
```

# Hooks

Smriti keeps an ordered list of hooks. A hook is one object with optional methods (each has a no-op default). Every operation
(`memory_remember`, `_update`, `_forget`, `_search`, `_item`, `_answer`, `_export` and the rest) goes through the list, so one
value can restrict, rewrite, filter, audit and notify. Hooks are Smriti's one extension mechanism: Smriti stores and finds notes, and
anything that decides who may see or change which notes is built on this list.

With an empty list nothing here runs and every tool behaves exactly as before.

## Worked examples

Four things you can do in 15 minutes. Each one is run by a test (`node --test examples/hooks/examples.test.mjs`, `cargo test -p smriti-addon-example`).
The commands assume `smriti` is on your PATH and you are in the repository root.

### 1. A remote hook service (Node)

[examples/hooks/log-hook.mjs](../examples/hooks/log-hook.mjs) is 40 lines with no packages. It implements `/before`, `/after`, `/done` and `/error`,
writes one JSON line per call (with the `principal` and `client` Smriti sent), masks e-mail addresses in what is stored (by returning changed `args` from
`/before`) and denies `memory_forget` (a `200` with `"verdict": "deny"`). The whole of the idea is one route:

```js
"/before": (b) => {
  if (b.op.name === "memory_forget") return { verdict: "deny", reason: "not allowed here" };
  const args = { ...b.op.args };
  if (typeof args.text === "string") args.text = args.text.replace(EMAIL, "[email]");
  return { verdict: "allow", args };            // args replaces the call's arguments; the tool checks them again
},
```

```sh
node examples/hooks/log-hook.mjs 8797 &                                  # the hook service
echo '[{"id":"log","url":"http://127.0.0.1:8797"}]' > hooks.json
smriti serve --db demo.db --hooks hooks.json &                           # every call now passes through it
node examples/hooks/scenario.mjs http://127.0.0.1:8787/mcp "$(cat demo.db.token)"    # remember, search, item, answer, forget (denied)
```

Any language works: the contract is plain JSON over HTTP (see "Remote hook contract" below, and the fixture [hook-contract.json](hook-contract.json)).
Keep `/done` idempotent on `request_id`; a hook that is down refuses the call unless its entry says `"failure": "open"`.

### 2. Access control with plain hooks

[examples/hooks/access.mjs](../examples/hooks/access.mjs) is a hook service that limits what a call may see and do, using only the four endpoints:
`/before` narrows the scope to subject `ana` and denies any note of kind `secret`; `/after` keeps only notes about `ana` in what a read returns (and in what
`memory_answer` may use); `/done` is told whether the call had an effect (`effect` or `no_effect`). Nothing else is needed: scope, deny, filter and report are all
parts of the hook contract below.

```sh
node examples/hooks/access.mjs 8799 &
echo '[{"id":"access","url":"http://127.0.0.1:8799"}]' > hooks.json
smriti serve --db demo.db --hooks hooks.json &
```

Writing a note for subject `bob` or of kind `secret` now answers `Not allowed: ...`; searches only see `ana`'s notes. Leave `failure` at its default (`closed`) for a hook
like this: if it cannot be reached, the call is refused rather than let through. In Rust the same hook is a struct that implements `before`, `after` and `done`
(see "The trait" and the test `a_plain_hook_can_do_access_control` in `crates/smriti-mcp/tests/hooks.rs`).

### 3. An add-on crate (Rust)

[examples/addon](../examples/addon) is a crate that adds two tools, `journal_add` (a write) and `journal_list` (a read), with a table of its own. It implements
`AddOn` (`tools()` lists them, `call()` runs one) and the host passes it to `handle_hooked_addon`, which sends every call through `Chain::run_op`:

```rust
let mut addon = smriti_addon_example::Journal;
smriti_addon_example::install(&mut db)?;                          // creates the table, once
let mut chain = Chain::new("local");
chain.push(&mut my_hook);                                         // the same hooks as for the built-in tools
let (reply, _) = handle_hooked_addon(&mut db, &env, &mut Access::open(Scopes::ALL), &mut chain, Some(&mut addon), body, &mut models);
```

[examples/addon/tests/journal.rs](../examples/addon/tests/journal.rs) shows what the chain gives an add-on tool for free: a read-only sign-in does not see
`journal_add`; a hook can rewrite the text before it is stored, deny the call, trim `journal_list` notes in `after`, and an `in_txn` error rolls the add-on's
row back with the write. Without the `AddOn` trait, call `chain.run_op(&mut db, &env, OpDesc::new("journal_add", OpKind::Write, args), |tx, op| ...)` directly.
The test suite builds and runs this crate with the rest of the workspace.

### 4. Telling agents apart

Hooks always get a `principal`, and over HTTP an optional `client`.

- **One process per agent (reliable).** Each agent gets its own `smriti serve` (own port; give each its own `--db` unless you want them to share notes through one file) or `smriti stdio`, started with
  `--principal NAME`. A hook that sees `"principal": "claude-code"` knows which process called, because the agent can only reach its own.

  ```sh
  smriti serve --db claude.db --addr 127.0.0.1:8787 --principal claude-code --hooks hooks.json &
  smriti serve --db cursor.db --addr 127.0.0.1:8788 --principal cursor      --hooks hooks.json &
  ```
  In a stdio config, put it in the arguments: `"args": ["stdio", "--db", "...", "--principal", "cursor"]` (see [CLIENTS.md](CLIENTS.md)).
- **A label per request (convenient).** One server, and each agent sends the header `x-smriti-client: NAME` (most MCP clients can add headers). The hook
  sees `"client": "NAME"`. The laptop has one shared token, so this is a label the caller chooses, not proof; use it for logs, quotas and routing.
  Rename the header with `--client-header` (see "Header names").
- **On Cloudflare** `client` is the OAuth client id of the connected app, issued by the sign-in, so it cannot be chosen by the caller.

[log-hook.mjs](../examples/hooks/log-hook.mjs) prints both fields, so you can watch them: `{"stage":"before","principal":"cursor","client":"agent-a",...}`.

## The trait

```rust
pub trait Hook {
    fn ops(&self) -> OpSet { OpSet::ALL }                 // which operations it hears; OpSet::only(&["remember", "writes"])
    fn failure(&self) -> FailPolicy { FailPolicy::Closed }// Closed | Open: what it means when the hook cannot answer
    fn before(&mut self, cx: &mut Ctx, op: &mut Op) -> Verdict { Verdict::Allow }   // Allow | Deny(reason) | Fail(why)
    fn in_txn(&mut self, cx: &Ctx, op: &Op, db: &mut dyn Db) -> Result<(), String> { Ok(()) }
    fn after(&mut self, cx: &Ctx, out: &mut Output) {}    // remove notes or redact text, nothing else
    fn done(&mut self, cx: &Ctx, outcome: Outcome) {}     // Effect | NoEffect; cannot change the reply
    fn error(&mut self, cx: &Ctx, err: &str) {}           // the call failed after this hook allowed it
}
pub struct Ctx { pub request_id: String, pub principal: String, pub client: String, pub seq: usize, pub scratch: serde_json::Value }
pub struct Op { pub name: String, pub args: Value, pub targets: Vec<OwnedTarget>, pub scope: Option<Scope> }
pub struct Output { pub op: String, pub notes: Vec<OutNote> }          // OutNote { key, kind, subject, text }
```

`cx` is per request: the same `request_id` reaches every stage of one call, and `cx.scratch` is the hook's own slot for that
request (it starts `null`; write it in `before`, read it in `in_txn`, `after` and `done`). A hook is `&mut self`, so it can also keep
state of its own.

Host entry points:

```rust
let mut chain = Chain::new("principal");        // who the connection is
chain.push(&mut redact).push(&mut audit);       // list order is call order
let (reply, after) = smriti_mcp::handle_hooked(&mut db, &env, &mut Access::open(scopes), &mut chain, body, &mut models);
```

`handle_with` is `handle_hooked` with an empty chain.

## One call, stage by stage

1. **`before`**, in list order. Each hook sees the earlier hooks' changes. It may allow, deny, change `op.args` (the text to store, a
   query) and narrow `op.scope`. The first deny stops the chain, and every hook that had already allowed gets `done(NoEffect)`
   (the denier does not), so no hook is left waiting for a call that was refused. A deny reaches the caller as `Not allowed: <reason>`.
   A hook may not change what the call is about (`op.targets`: which kind and subject of note) or the `scope` argument the caller
   sent, and a scope can only narrow. Doing so refuses the call.
   Changed arguments are read again by the tool, so every check of the tool (length, subject syntax) still applies.
   Argument changes are honoured for `memory_remember`, `_update`, `_search` and `_answer`; for the others they are read but do not
   retarget anything.
2. **`in_txn`**, for a write, inside the write's own storage transaction, after the write and before commit. Every hook runs. An `Err`
   from a fail-closed hook rolls the whole write back (the note and every row any hook wrote) and the call fails with that reason.
   From a fail-open hook the error is ignored. `memory_erase` is not run in a transaction and has no `in_txn`.
3. **`after`**, in list order, on what `memory_search`, `memory_item` and `memory_export` return, and on the notes `memory_answer` would
   offer the model (there `text` is empty: a note is judged before its text is used). A hook can only remove notes or change their
   `text`. After each hook, anything it added, or moved to another kind or subject, is dropped: the result is always a subset.
4. **`done`**, when the call is over, with `Effect` (it ran and finished) or `NoEffect` (it failed, or a later hook refused it). It reacts (send a webhook,
   undo something `before` set up); it returns nothing.
5. **`error`**, when the call failed after the hook allowed it, then `done(NoEffect)`.

A call that cannot run (a bad argument, a missing note) fails with its own error before any hook is asked. `NoEffect` never reaches
a hook that did not allow the call.

## Failure policy

`failure()` says what it means when a hook cannot answer. A hook says so by returning `Verdict::Fail(why)` from `before` (a remote
hook: unreachable, timed out, no verdict) or `Err` from `in_txn`.

- **Closed** (the default, for anything that can deny): `before` refuses the call, `in_txn` rolls the write back.
- **Open**: the failure is ignored and the call goes on.

## Operations a hook hears

`ops()` returns an `OpSet`: `OpSet::ALL` or `OpSet::only(&[..])`, with tool names (`memory_remember` or just `remember`) and the
groups `"writes"` and `"reads"`. A hook that does not listen to an operation is never asked about it and never told `done`.

## Targets and scope

What a hook is told about a call, and what it may do to it:

- **principal** and **client**: who is calling (see "Who is calling"). Smriti does not interpret them.
- **op name**: the tool's name, for example `memory_remember`.
- **targets** `{kind, subject, id}`: what a call is about.
  - one existing note (`memory_item`, `memory_update`, `memory_forget`): that note's own kind, subject and key, which only Smriti knows;
  - a note about to be written (`memory_remember`): the kind and subject being written, `id` empty; a call with `notes` lists each distinct kind and subject;
  - a call about no single note (`memory_search`, `memory_export`, `memory_answer`, and the brain tools): the list is empty.
- **scope** `{subjects?: [text], kinds?: [text], any_of?: [rule]}`: a limit on which notes can be seen (`any_of`: see "Labels and the scope filter"). A missing list limits nothing; an empty list matches nothing. A note stored
  with no subject counts as `me`. A `before` hook may narrow `op.scope` (the effective scope is the intersection); it can never widen it.
- **request id**: Smriti's id for one `tools/call` (a batch has one per call), the same in every stage.

`memory_search`, `memory_item`, `memory_export` and `memory_answer` also accept `scope` in their arguments: the effective scope is what the hooks left,
narrowed by the call's own. A note outside it is not found (`memory_item`, `memory_update`, `memory_forget` answer "No note with that key"), is not in an export
page, takes no place in a search's limit and is not counted. It is applied inside the query, before ranking and the result limit. An unknown key inside `scope`,
or a list that is not a list of texts, is an error. The field is named `scope`: an unrecognised argument is ignored, so a gateway must not send it under another name.

## Labels and the scope filter

A host application can say three things about a note, and limit reads by them inside the store, so that a note a caller may not see is never
read out, ranked, counted or sent to a model. Smriti stores these and matches them; it gives them no meaning of its own.

| Field | Meaning | Set by |
|---|---|---|
| `author` (up to 200 bytes) | who wrote the note | `memory_remember` (per call, or per note of `notes`) |
| `label` (up to 64 bytes) | the host's class for it, such as `private` | `memory_remember`; later `memory_update {key, label}`, with or without `text` |
| `origin` (up to 200 bytes) | where the content came from, such as who issued a document | `memory_remember` |

**They are the host's to set.** Smriti stores what a call with write access sends. A host that puts a model in front of the store must remove or
overwrite these arguments (a `before` hook, or its gateway). `memory_update` copies all three to the new version. A `label` given to it applies to
every version of the note; without `text` nothing else changes and the key stays. `memory_item`, `memory_search` hits, `memory_export` and a store
move carry them; a note that has none shows no field.

**Rules.** `scope.any_of` is a list of rules; a note must pass at least one:

```json
{"any_of": [
  {"authors": ["ana"], "unlabelled": true},
  {"subjects": ["kid"], "labels": ["daily", "school"]},
  {"origins": ["ana"]},
  {"keys": ["n/18c2-1a2b3c"], "unlabelled": true}
]}
```

- A rule has any of `authors`, `subjects`, `labels`, `origins`, `keys`, `unlabelled`. Every list it names must hold the note's value. A list it
  does not name is not tested.
- `null` inside `authors`, `labels` or `origins` stands for a note that has none; without it, a note with none does not match that list.
- **A note with no label is hidden unless a rule says so**, with `"unlabelled": true` or `null` in `labels`, whatever else the rule names.
- A rule that names no list admits nothing; `any_of: []` admits nothing. A list of `keys` holds exact keys: a new version has a new key.
- Two narrowings (the connection's, a hook's, the call's own `scope`) all hold: a note must pass one rule of each. In JSON the second and later
  lists are `and_any_of: [[rule, ..], ..]`.
- At most 64 rules in a list and 500 entries in a rule's list. A scope that cannot be read refuses the call.

**Derived content.** A fact, take or contradiction is returned only when every note it rests on passes the scope. The brain never reads notes of
different subject, author, label or origin in one model call, never compares or merges their facts, and does not embed a chat message together
with one marked otherwise (notes with no author, label or origin are read together as before). A pages tool result sums and counts across the
whole store, so pages are returned only to a scope that hides no live note; a person is listed only when every note that named them passes.
With `any_of` in the scope, `memory_facts`, `memory_people` and `memory_pages` answer, filtered this way; a scope of only subjects, kinds or
times refuses them as before. `memory_answer` works under any scope and offers the model only what passes (no compiled pages or disagreements).
`memory_import_chat`, `memory_resolve`, `memory_person`, `memory_hint` and `memory_erase` stay refused to any limited connection. A write under a
scope must be of a note the scope admits.

What is derived carries the **strictest** label of its sources, and all their `authors` and `origins`. The order is the host's:
`SMRITI_LABEL_ORDER=private,health,school` (strictest first; default `private`). A source with no label is stricter than any, so the result then has
none; labels not listed rank after the listed ones, by name.

**Limits.** The keyword index's word statistics cover the whole store, so hidden notes can move the order of visible ones, never their content.
Changing a label does not run extraction again: a fact read earlier from another note, while the two were marked alike, keeps its words.

An add-on's own queries must apply the scope they are given: `Scope::clause` (SQL) or `Scope::allows_note` and `Scope::in_window`.

How the jobs of an access-control hook map onto stages:

| Job | Stage |
|---|---|
| Limit what the call may see, refuse a kind or subject | `before`: narrow `op.scope`, return `Deny(reason)` |
| Change what is stored or asked | `before`: change `op.args` |
| Write a row together with the note, and fail the write if the row cannot be written | `in_txn` (same process only) |
| Drop or redact notes in a result | `after` |
| Learn what happened | `done(Effect \| NoEffect)` and `error` |

## Not covered

- A rule finer than a scope can say belongs in `after`, which sees each note.
- The brain's pages, facts and people carry no subject: a scope without `any_of` does not get them, and `memory_answer` omits compiled pages and
  disagreements when a scope or a hook is in play. `after` is not asked about facts, pages or people; limit those with `any_of`.

## Shipped example hooks (`smriti_mcp::hooks::examples`)

| Hook | Stage | What it does |
|---|---|---|
| `RedactWrites` | `before` | masks e-mail addresses (`[email]`) and phone numbers (`[phone]`) in the text of `memory_remember` (also each note of `notes`) and `memory_update`. Plain dates and ids stay. |
| `NotifyOnRemember` | `done` | after a `memory_remember` that took effect, calls your `post(url, json)` with `{event, request_id, principal, notes: [{kind, subject}]}`. Never the text. A failed post is ignored. |
| `AuditRows` | `in_txn` | writes a row in `smr_hook_audit(request_id, op, principal, targets, at_s)` for each write, in the write's own transaction: the row exists if and only if the write does. |

## Add-on operations

A crate that adds its own operations to Smriti runs them through the same chain, so every hook (in-process, `--hooks FILE`,
`SMRITI_HOOKS`, the Cloudflare list) applies to them:

```rust
use smriti_mcp::hooks::{Chain, OpDesc, OpKind};
let out = chain.run_op(&mut db, &env, OpDesc::new("journal_add", OpKind::Write, args), |tx, op| {
    // `tx` is the write's own transaction; `op.args` / `op.scope` are what the hooks left.
    Ok(json!({"saved": true}))
})?;
```

`run_op` does `before` -> the closure (a write inside one storage transaction together with each hook's `in_txn`, so an `Err` there undoes
it) -> `after` -> `error` / `done`, with the same rules as a built-in tool: the first deny stops the chain, a fail-closed failure
refuses, a hook may not change `targets` or the `scope` argument, and a scope only narrows. Hooks pick the operation by `OpDesc::name`
(an `OpSet` names it; use your own prefix, not `memory_`); the groups `"writes"` and `"reads"` follow the `OpKind` you declare. If the
result has a `notes` array of `{key, kind, subject, text}`, `after` hooks may remove notes and redact `text` (and `count`, if present, follows).
With no hook listening, the closure just runs (a write still in one transaction). `OpDesc` also carries `principal` (empty: the chain's), `scope`
and `targets`.

To serve the operations as MCP tools, implement `smriti_mcp::AddOn` (`tools()` lists `AddOnTool {name, description, input_schema, kind}`;
`call(name, op, db)` runs one) and pass it to `handle_hooked_addon` (or `hooks::plan_addon` on a host that plans first, as Cloudflare does). A tool
is listed and callable only with the scope its kind needs (`smriti:read` for a read, `smriti:write` for a write) and every call goes through
`run_op`. On the Cloudflare host `/after` is applied by the Worker to the built-in read tools; a host serving add-on operations applies its remote `/after` to their `notes` itself. A local host reads the same hook list with `smriti_server::hookcfg::{load, instantiate}` (the `smriti-server` crate also builds as a library).

## Transaction rules

- A write runs in one storage transaction. `in_txn` hooks run inside it, after the write and before commit, in list order; an `Err` from a
  fail-closed hook rolls back the note and every row any hook wrote. Only code in the same process can join it (a Rust host with
  `handle_hooked`).
- `before` and `after` run outside the transaction; `done` and `error` run after it ended, so they cannot undo anything: they react.
- A remote hook has no `in_txn`. To record something atomically, do it in `/before` and undo it on `/done` with `no_effect`, or use the
  in-process `AuditRows`. A hook that keeps its own rows in the same store (an in-process hook) writes them in `in_txn`: the rows and the note commit together
  or not at all, and an `Err` rolls both back.
- `memory_erase` runs no transaction hook (it destroys the whole store).

## Cloudflare host

The Worker keeps the list in the variable `SMRITI_HOOKS` (JSON). Each entry:

```json
[
  {"id": "access", "binding": "ACCESS_SVC"},
  {"id": "audit", "kind": "hook", "url": "https://hooks.example/smriti", "ops": ["writes"], "failure": "open", "timeout_ms": 3000}
]
```

- `binding` is the name of a service binding of the Worker (its `fetch` is called), or `url` is a base URL. One of them is required.
- `kind`, if given, is `"hook"`. `ops`, `failure` (`"closed"` default, `"open"`) and `timeout_ms` (default 5000) are optional.
- The bearer token of an entry is the Worker secret `SMRITI_HOOK_TOKEN_<ID>` (the id upper-cased, other characters as `_`).
- A list that still has `"kind": "authorizer"`, or a Worker that still sets `SMRITI_AUTHORIZER` or `SMRITI_AUTHORIZER_URL` (0.5.x), fails with a message that points to
  "Migrating from an authorizer" in [CHANGELOG.md](../CHANGELOG.md); it is never ignored.
- A list that does not parse, or names a missing binding, makes the Worker fail the request: it never runs without hooks the owner asked for.

A `kind: "hook"` entry gets JSON POSTs. The exact wire contract is the next section.

## Remote hook contract

The same on the Cloudflare Worker and the local server (`smriti serve`). A runnable fixture of every request and reply (including a request with `client`) is
[hook-contract.json](hook-contract.json); `crates/smriti-server/tests/hook_contract.rs` checks the local server against it.

**Transport.** For each stage Smriti sends `POST <url or binding><path>` with `content-type: application/json` and, when the entry
has a token, `authorization: Bearer <token>`. The body is one JSON object. Do not redirect. Every endpoint must answer with status
**2xx and a JSON body** (`{}` is fine). Anything else is a *failure of that call*: any non-2xx status, a body that is not JSON,
a connection error, or no answer within `timeout_ms` (default 5000, the whole request: connect, send and read). A verdict is never
carried in the status code: a deny is a `200` with `"verdict": "deny"`.

**What a failure means** is the entry's `failure` policy: `closed` (default) refuses the call (`/before`), or removes every note from
the reply (`/after`); `open` lets the call and the notes through unchanged. The refused call reaches the caller as `Not allowed: <reason>`.

**Retries.** `/before` and `/after` are sent once. `/done` is retried once if it fails (two attempts at most). `/error` is sent once and
a failure is ignored. Make `/done` idempotent on `request_id`.

**Order.** One operation: `/before` (each listening entry in list order, each seeing the earlier entries' changes) then the call, then
`/after` (only for `memory_search`, `memory_item`, `memory_export` and the notes a `memory_answer` would offer), then `/error` (only if the
call failed after the entry allowed it), then `/done`. `request_id` and `principal` are the same in every call of one operation. A call
that cannot run (bad argument, missing note) is never offered to a hook. The entry that denies is not sent `/done`; entries that had already
allowed get `/done` with `no_effect`. An entry only hears the operations its `ops` list names.

### Who is calling: `principal` and `client`

Every request carries `principal`, and, when the transport knows it, an optional `client`. Both are the same in every request of one
operation. `client` is **absent** (not empty) when there is none, so a hook written before it existed sees no change.

| Transport | `principal` | `client` |
|---|---|---|
| `smriti serve` (HTTP, bearer token) | `--principal NAME`, else `$SMRITI_PRINCIPAL`, else `local` | the request header `x-smriti-client` (name configurable, see "Header names"), if the caller sent one (1 to 128 printable characters) |
| `smriti stdio` | `--principal NAME`, else `$SMRITI_PRINCIPAL`, else `local` | none |
| Cloudflare, OAuth sign-in | the token's user id | the OAuth client id the token was issued to (one per connected app) |
| Cloudflare, static `SMRITI_API_TOKEN` | `api-token` | none |

The local server has one shared bearer token, so it cannot prove which agent is calling: `x-smriti-client` is a label the caller
chooses (most MCP clients can send extra headers), good for telling agents apart in logs, quotas and routing, but **not** proof of
identity. To tell agents apart reliably on a laptop, run one `smriti serve` or `smriti stdio` per agent with its own `--principal`.
On Cloudflare the OAuth client id is issued by the sign-in and is not chosen by the caller.

### Header names

Smriti reads and sends one custom HTTP header; every other header it touches is a standard one (`authorization`, `origin`,
`content-type`, `content-length`, `connection`, `www-authenticate`, `server-timing`) and is not configurable.

| Setting | Default | Purpose |
|---|---|---|
| `smriti serve --client-header NAME` or `$SMRITI_CLIENT_HEADER` | `x-smriti-client` | Request header whose value (1 to 128 printable characters) is sent to hooks as `client`. |

The name must be an RFC 7230 token (letters, digits and ``!#$%&'*+-.^_`|~``, at most 64), is matched case-insensitively, and may not be
`authorization`, `host`, `cookie`, `set-cookie`, `origin`, `connection`, `transfer-encoding`, `expect`, `upgrade`, `te`, `trailer`,
`www-authenticate` or any `content-*`: `smriti serve` refuses to start with such a name. Once a name is set, the default name is ignored.
The Cloudflare host reads no custom header (its `client` is the OAuth client id), and the requests Smriti sends to a hook carry only
`content-type` and, with a token, `authorization`, so it has nothing to configure there.

### `POST /before`

Request:

```json
{"request_id": "string", "principal": "string",
 "op": {"name": "memory_remember",
        "args": {"text": "...", "kind": "fact", "subject": "demo"},
        "targets": [{"kind": "fact", "subject": "demo", "id": ""}],
        "scope": null}}
```

`op.name` is the tool name. `args` are the tool's arguments as sent (plus earlier entries' changes). `targets` are the notes the call is
about (`id` is empty for a new note; the list is empty for a call that touches no single note). `scope` is what the call may see so far:
`null` (no limit) or `{"subjects": [..] | null, "kinds": [..] | null}`.

Reply (`200`):

```json
{"verdict": "allow" | "deny", "reason": "string, for deny", "args": {..}, "scope": {"subjects": [..] | null, "kinds": [..] | null, "any_of": [rule, ..]}}
```

- `verdict` is required. Any other value, or none, is a failure (policy applies).
- `reason` (deny): shown to the caller; cut at 200 characters; `denied` if absent.
- `args` (allow, optional): a JSON object that replaces the call's arguments. Not an object: ignored. The tool validates the new
  arguments again. You may not change what the call is about (the target note) or the `scope` argument the caller sent: the call is then refused.
- `scope` (allow, optional): narrows the call's scope (intersection with what it had); it can never widen it.
- Unknown fields are ignored.

### `POST /after`

Request:

```json
{"request_id": "string", "principal": "string", "op": "memory_search",
 "output": {"notes": [{"key": "string", "kind": "string", "subject": "string", "text": "string"}]}}
```

`op` is a string here (the tool name). For `memory_answer` the notes are the candidates before any reaches the model, and `text` is empty.

Reply (`200`): `{"notes": [{"key": "string", "text": "string, optional"}]}`: the notes to keep, in any order. A note you leave out is removed. `text`
replaces the note's text (ignored for `memory_answer`). A key that was not in the request is dropped, so a hook can only remove notes or
redact text. A reply without a `notes` array is a failure.

### `POST /done`

Request: `{"request_id": "string", "principal": "string", "op": "memory_remember", "outcome": "effect" | "no_effect"}`. `no_effect` means the call
failed or a later entry refused it, so undo anything you set up in `/before`. Reply: `200` with any JSON (`{}`); the content is ignored.

### `POST /error`

Request: `{"request_id": "string", "principal": "string", "op": "memory_remember", "error": "string"}`, sent before `/done` (with `no_effect`).
Reply: `200` with any JSON; ignored.

There is no `/txn`. The object's wasm is synchronous and the transaction lives inside it: only a hook running in the same process
(a Rust host with `handle_hooked`) can join it, and a network call from inside would hold the write open on a service Smriti
cannot time out or roll back for it. A remote hook that must record something atomically should do it in `/before` and undo it on
`/done` with `no_effect`, or the audit row can be written in-process with `AuditRows`.

How a message runs (`hosts/cloudflare/hooks.mjs`): the wasm lists the calls
in the message (`hook_plan`, running nothing); for each call the entries that listen to it are asked in order; for `memory_answer`
the notes it would offer are filtered before any reaches the model; the wasm runs the message with the answers (a call nobody
answered for is refused); `/after` narrows what a read returns; `/done` (or `/error` then `/done`) is sent to every entry that allowed
the call. Limits of planning ahead: a message that reads a note it writes itself is refused when hooks are remote; a call whose
arguments a hook rewrote is stored without a vector (a vector of the original text would leak it) and the object's backfill embeds
the new text later.

## Local server (`smriti serve`, `smriti stdio`)

The laptop server takes the same JSON list as Cloudflare, from `--hooks FILE` or the variable `SMRITI_HOOKS` (a file name, or the
JSON itself when it starts with `[`). It is read once at start; a list that does not parse stops the server.

```json
["redact", "audit", "notify:https://hooks.example/events",
 {"id": "log", "url": "http://127.0.0.1:8797", "ops": ["writes"], "failure": "open", "timeout_ms": 3000}]
```

- A string is a built-in, in-process: `redact` (`RedactWrites`), `audit` (`AuditRows`, a row in `smr_hook_audit` inside each write's
  transaction) and `notify:<url>` (`NotifyOnRemember`, a JSON POST after a remember; never the text).
- An object is a remote hook with `url` (not `binding`: a service binding exists only on
  Cloudflare), `ops`, `failure` (`closed` default, `open`) and `timeout_ms` (default 5000). The bearer token is
  `$SMRITI_HOOK_TOKEN_<ID>`, as on Cloudflare.
- The principal is `local` unless you set `--principal NAME` (or `$SMRITI_PRINCIPAL`) on `serve` or `stdio`; over HTTP a caller may also send an `x-smriti-client` header, which reaches the hooks as `client` (see "Who is calling"). The wire shapes are the ones in the table above, so one remote hook serves both hosts unchanged.
- Unlike Cloudflare there is no planning step: each call is run through the list as it happens, and the built-ins are in the
  same transaction as the write. A remote `/after` that fails removes every note from the reply when the entry is `closed`.
- A `"kind": "authorizer"` entry (0.5.x) stops the server at start with a pointer to the migration note in [CHANGELOG.md](../CHANGELOG.md).
- Hooks apply to `serve` and `stdio`. `smriti export`, `import` and `erase` on the command line do not run them.

## Plan-then-run limits (Cloudflare)

The wasm is synchronous, so the Worker asks the hooks first and then runs the message with the answers. Consequences:

- A message that reads a note it writes in the same batch is refused when hooks are remote (the read could not be planned).
- A call whose arguments a hook rewrote is stored without a vector (a vector of the original text would leak it); the object's
  backfill embeds the new text later.
- A hook sees the arguments as sent plus the earlier hooks' changes, never the result of the call (only `/after` sees notes read).
- There is no `/txn` (see above).

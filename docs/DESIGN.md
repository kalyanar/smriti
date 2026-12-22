# Smriti design notes

How Smriti is put together, where it matters for people who extend it.

## Hooks: where they sit and why a remote one cannot be in the transaction

Every tool call is one pass through `handle_hooked`:

```
JSON-RPC message -> plan (which calls, which targets) -> for each call:
  before (hooks in order: allow | deny | change args, narrow scope)
  -> the tool runs -> in_txn (hooks in order, inside the write's transaction, before commit)
  -> commit -> after (hooks in order, on the notes read) -> done (effect | no_effect) / error
```

- **One list, one path.** Restricting, rewriting, filtering, auditing and notifying are all hooks, so they share one ordering and one
  failure rule instead of one slot each. Smriti has no other extension mechanism: access control is built on hooks, not into Smriti.
- **Narrowing only.** `after` can drop notes or redact text and nothing else; what a hook adds or moves to another kind or subject is
  discarded, and `before` may not change a call's targets or widen its scope. A hook can therefore only make a call safer, never
  reach further than the caller could.
- **Closed by default.** A hook that cannot answer refuses the call (`in_txn`: rolls it back) unless its entry says `open`.
- **`done` is a reaction.** It runs after the result is decided and returns nothing, so a hook that set something up in `before` can undo
  it but cannot change the reply. The first deny sends `done(no_effect)` to every hook that had already allowed.
- **Why a remote hook has no `in_txn`.** The transaction lives inside the store: SQLite natively, the Durable Object's storage on
  Cloudflare, where the wasm is synchronous and cannot wait for a network reply. A call out from inside would hold the write open on a
  service Smriti cannot time out or roll back for, and a remote service cannot commit with the write in any case. So on Cloudflare the
  host asks the remote hooks first (`hook_plan` lists the calls, running nothing), runs the wasm with the answers, and tells the hooks
  afterwards. Anything that must commit with the write runs in process.
- **The cost of that choice.** Plan-then-run means a hook never sees a call's result (only `/after` sees notes that were read), a
  message that reads what it writes in the same batch is refused when hooks are remote, and a rewritten call is stored without a
  vector until the object's backfill embeds the new text. The laptop server has none of these limits for its built-in hooks.
- **Cost when unused.** With an empty list no hook code runs and a call takes the path it took before hooks existed.

## Who is calling, and add-on operations (0.5.1, 0.5.2)

- **Principal and client.** Every request a hook receives names a `principal` (who the connection is: the OAuth user on Cloudflare; `local` or
  `--principal` on a laptop) and, when the transport knows it, a `client` (the OAuth client id on Cloudflare; the `x-smriti-client` label on
  `smriti serve`, renamable with `--client-header`). The laptop has one shared bearer token, so `client` there is a caller-chosen label and not
  proof: to tell agents apart reliably, run one process per agent with its own `--principal`. `client` is absent when unknown, so older hooks see no change.
- **Add-ons use the same path.** An add-on crate's operation runs through `Chain::run_op` (or `AddOn` and `handle_hooked_addon` for MCP tools), which is the
  path a built-in tool takes: `before`, the closure inside one transaction with each hook's `in_txn`, `after` on a `notes` array, then `error` and `done`.
  So an add-on gets deny, rewrite, filter and audit from the hooks the owner configured, without a second mechanism.
- **Schemas are tested against handlers.** A test checks that every argument a tool handler reads is in its `inputSchema` (0.5.2 added `subject` and the
  per-call `scope` that had been missing), so a client that trusts `tools/list` sees every argument.

Reference: HOOKS.md. Examples: EXAMPLES.md, and the worked examples at the top of HOOKS.md.

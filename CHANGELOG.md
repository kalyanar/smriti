# Changelog

## 0.6.0 (breaking)

Smriti is a memory store with one extension mechanism: an ordered list of hooks (`before`, `in_txn`, `after`, `done`, `error`). The separate authorizer
concept is removed; access control is something you build on plain hooks.

- **Removed:** the `Authorizer` trait and `Decision`, the `hooks::authorizer(a)` adapter, `Access::connect` and the `authorizer` field of `Access`,
  `Decided`, `Planned` (authorizer form), `Asked` and `plan` of the old module, the `"kind": "authorizer"` hook entry (local server and Cloudflare),
  the remote endpoints `/scope`, `/check`, `/filter` and `/settle`, the Cloudflare `SMRITI_AUTHORIZER`, `SMRITI_AUTHORIZER_URL` and
  `SMRITI_AUTHORIZER_TOKEN`, `hosts/cloudflare/authz.mjs`, `docs/AUTHORIZER.md` and `examples/hooks/authorizer.mjs`.
- **Renamed:** the Rust module `smriti_mcp::authz` is now `smriti_mcp::access` (it keeps `Access`, `Scope`, `Target`, `parse_scope`). `Outcome`
  (`Effect` | `NoEffect`) is now `smriti_mcp::hooks::Outcome`.
- **Unchanged and still available to any hook:** `before` can deny or rewrite `op.args` and narrow `op.scope` (a `scope` argument can only be narrowed);
  `in_txn` runs inside the write's transaction and an `Err` rolls it back; `after` can remove or redact notes in a read result and in the notes
  `memory_answer` would use; `done(Effect | NoEffect)` and `error` report what happened; every stage gets `request_id`, `principal`, `client`, the op
  name and its targets.
- **Startup check.** A hook list that still has `"kind": "authorizer"` (or a Worker that still sets `SMRITI_AUTHORIZER` or `SMRITI_AUTHORIZER_URL`) is not
  ignored: `smriti serve` and `smriti stdio` refuse to start, and the Worker fails the request, with a message that points here.
- **Docs and examples:** `docs/HOOKS.md` has an "Access control with plain hooks" example and a "Targets and scope" section (the scope rules that were in
  `AUTHORIZER.md`); `examples/hooks/access.mjs` replaces the authorizer example; the README and `docs/EXAMPLES.md` show the same hook in Rust.
  `docs/hook-contract.json` covers the four hook endpoints only.
- **Also in this release (documentation and examples):** README quick start that runs as written, Cloudflare deploy steps, the tool list with every argument and
  a configuration reference; `docs/HOOKS.md` opens with worked examples (remote hook, access control, add-on crate, telling agents apart); `docs/CLIENTS.md`
  (generic MCP JSON, Claude Code, Claude Desktop, Cursor, hosted agents); `examples/addon` (a Rust add-on crate with tests), `examples/quickstart.sh` and
  `examples/hooks/examples.test.mjs` (`node --test`, runs the hook services and the client configs against a real `smriti`).
- The crates and the Worker package are version 0.6.0.

### Migrating from an authorizer

A former authorizer becomes one plain hook. The stages map like this:

| Authorizer (0.5.x) | Hook (0.6.0) |
|---|---|
| `scope(principal)`, or `/scope` | `before`: narrow `op.scope` (remote: return `"scope"` from `/before`). A refusal is `Deny` |
| `check(request_id, action, target)`, or `/check` | `before`: look at `op.name` and `op.targets`, return `Allow` or `Deny(reason)` (remote: `{"verdict":"allow"\|"deny","reason"}`) |
| `commit(..., db)` | `in_txn(cx, op, db)`: same transaction, `Err` rolls the write back |
| `allow_result(...)`, or `/filter` | `after(cx, out)`: remove notes from `out.notes` (remote: `/after` returns the notes to keep) |
| `settle(request_id, outcome)`, or `/settle` | `done(cx, outcome)`: `Effect` or `NoEffect` (remote: `/done` with `"outcome":"effect"\|"no_effect"`) |

Rust: replace `impl Authorizer for X` by `impl Hook for X` with the methods above, `chain.push(&mut x)` instead of `authorizer(x)` or `Access::connect`, and
`Access::open(scopes)` where you had an authorizer. A hook sees every target of a call in `op.targets` at once (an authorizer was asked once per target);
a call that touches no single note has an empty list. Remote: list the service as a plain entry, `{"id":"access","url":"..."}` (no `kind`), and serve
`/before`, `/after` and `/done` instead of `/scope`, `/check`, `/filter` and `/settle`; see `examples/hooks/access.mjs`. `/before` and `/after` get the same
`request_id`, `principal` and `client` as the old calls. Set `failure` to `"closed"` (the default) to keep the old behaviour that an unreachable service denies.

## 0.5.2

- **Fix: `subject` was missing from `memory_remember`'s input schema** (the handler always accepted it), so agents never passed it. It is now in the
  schema, also per note inside `notes`. The read tools (`memory_search`, `memory_item`, `memory_export`, `memory_answer`) now list their optional
  `scope` argument too. A test checks that every argument a handler reads is in its tool's schema.
- **Hook requests identify the caller.** New optional `client` field in every remote hook request (`/before`, `/after`, `/done`, `/error`): the OAuth
  client id on Cloudflare, the `x-smriti-client` header (a caller-chosen label) on `smriti serve`. `smriti serve` and `smriti stdio` take
  `--principal NAME` (or `$SMRITI_PRINCIPAL`) in place of the fixed `local`. In Rust, `Ctx::client` and `Chain::with_client`. The field is absent when
  unknown, so existing hooks are unaffected. See "Who is calling" in `docs/HOOKS.md`; `docs/hook-contract.json` has a request with `client`.
- **Configurable header name.** `smriti serve --client-header NAME` (or `$SMRITI_CLIENT_HEADER`) renames the client-label header (default `x-smriti-client`);
  it must be an RFC 7230 token, is matched case-insensitively, and standard names (authorization, host, cookie, content-*, ...) are refused at start.
  `docs/HOOKS.md` has a "Header names" table (it is the only custom header Smriti reads or sends).
- The crates and the Worker package are version 0.5.2.

## 0.5.1

- **Add-on operations under the hook chain.** `Chain::run_op(db, env, OpDesc, f)` runs an add-on crate's own operation exactly as a
  built-in tool runs: `before` (deny, rewrite the arguments, narrow the scope), the closure (a write inside one storage
  transaction together with every hook's `in_txn`), `after` on a `notes` array in the result, then `error` and `done`. Hook
  selection by operation name (`OpSet`, with `"writes"` / `"reads"` following the `OpKind` the add-on declares) and `FailPolicy`
  work as for built-ins, so hooks from `--hooks FILE`, `SMRITI_HOOKS` and the Cloudflare list apply to add-on operations.
- **Add-on MCP tools.** `AddOn` and `handle_hooked_addon` (and `hooks::plan_addon` for hosts that plan first) list an add-on's
  tools next to the built-in ones and send every call through `run_op`. `OpSet::contains_kind` is new.
- **`smriti-server` is also a library** (`smriti_server::hookcfg`), so a host that serves add-on operations can read the same hook list.
- **Hook contract.** `docs/HOOKS.md` has an exact "Remote hook contract" (fields, status codes, timeouts, retries, order) and
  `docs/hook-contract.json` is a fixture of every request and reply, checked by `crates/smriti-server/tests/hook_contract.rs`.
- **Fix (local server):** a remote `/after` reply without a `notes` array was read as "keep nothing" even for a fail-open hook. It is now a
  failure, as on Cloudflare: fail-closed removes the notes, fail-open leaves them.
- The crates and the Worker package are version 0.5.1.

## 0.5.0

- **Hooks.** Smriti keeps an ordered list of hooks that every operation passes through. A hook is one object with optional
  methods: `before` (allow, deny, or change the input and narrow the scope), `in_txn` (inside the write's own transaction; an
  error rolls the whole write back), `after` (remove notes or redact text; it can only narrow), `done` (react once the call is
  over) and `error`. The first deny stops the list and every hook that had allowed hears `done(NoEffect)`. Each hook says which
  operations it hears and whether a failure is fail-closed (the default) or fail-open. An empty list behaves exactly as before.
  See `docs/HOOKS.md`.
- **Authorizer port.** A subject on every note (`memory_remember` takes `subject`), a scope (`subjects`, `kinds`) applied inside
  the query before ranking and the result limit, and `scope`, `check`, `commit`, `settle` and a per-note filter for `memory_answer`.
  An authorizer is now a hook: `authorizer(a)` maps its calls onto `before`, `in_txn`, `after` and `done`, and `Access` with
  `handle_with` works as before. See `docs/AUTHORIZER.md`.
- **Example hooks:** `RedactWrites` (masks e-mail addresses and phone numbers before a note is stored), `NotifyOnRemember`
  (tells a webhook, after the call, that notes were remembered; never the text) and `AuditRows` (an audit row in the write's own
  transaction).
- **Cloudflare host:** `SMRITI_HOOKS`, a JSON list of remote hooks and authorizers (service binding or URL, `ops`, `failure`,
  `timeout_ms`, a token secret per entry). A remote hook gets POSTs to `/before`, `/after`, `/done` and `/error`; an entry with
  `"kind": "authorizer"` keeps `/scope`, `/check`, `/filter` and `/settle`. `SMRITI_AUTHORIZER` and `SMRITI_AUTHORIZER_URL`
  still work and mean a list of one. A remote hook cannot join the write's transaction (the wasm is synchronous and the
  transaction lives inside it); only a hook running in the same process can.
- **Local server:** `smriti serve` and `smriti stdio` take the same list with `--hooks FILE` or `SMRITI_HOOKS`: built-ins by name
  (`"redact"`, `"audit"`, `"notify:<url>"`) and remote hooks or authorizers by `url`, with the same JSON shapes as Cloudflare.
- **Examples and docs:** `examples/hooks/` has a logging hook (with a deny rule and e-mail masking), a small authorizer, a scenario
  script and `sample-run.md`, a real run on both hosts with its hook log. `docs/HOOKS.md` is the full reference, `docs/DESIGN.md`
  says where hooks sit in a call, and `docs/EXAMPLES.md` has runnable hook examples.
- The crates and the Worker package are version 0.5.0.

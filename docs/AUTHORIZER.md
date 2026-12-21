# Authorizer hooks

An optional port that lets an outside authorizer decide what Smriti's tools may see and do. Smriti is authorizer-agnostic: it has
no knowledge of any particular product, only the four calls below. With no authorizer configured nothing here runs and the tools
behave as before (`handle` is `handle_with` with `Access::open`).

## Vocabulary

- **principal**: a text the host knows about the connection (the signed-in client or user). Smriti does not interpret it.
- **action**: the tool's name, for example `memory_remember`.
- **target** `{kind, subject, id}`: what a call is about.
  - one existing note (`memory_item`, `memory_update`, `memory_forget`): that note's own kind, subject and key;
  - a note about to be written (`memory_remember`): the kind and subject being written, `id` empty; a call with `notes` is checked once
    for each distinct kind and subject, all under one request id;
  - a call about no single note (`memory_search`, `memory_export`, `memory_answer`, and the brain tools): all three empty.
- **scope** `{subjects?: [text], kinds?: [text]}`: a limit on which notes can be seen. A missing list limits nothing; an empty list
  matches nothing. A note stored with no subject counts as `me`.
- **request id**: Smriti's id for one `tools/call` (a batch has one per call).

## The port (Rust)

```rust
pub trait Authorizer {
    fn scope(&mut self, principal: &str) -> Result<Scope, String>;
    fn check(&mut self, request_id: &str, action: &str, target: &Target) -> Decision;      // Allow | Deny(reason)
    fn commit(&mut self, request_id: &str, action: &str, target: &Target, db: &mut dyn Db) -> Result<(), String> { Ok(()) }
    fn settle(&mut self, request_id: &str, outcome: Outcome);                              // Effect | NoEffect
    fn allow_result(&mut self, request_id: &str, action: &str, target: &Target) -> bool;
}
pub struct Access<'a> { pub scopes: Scopes, pub scope: Option<Scope>, pub authorizer: Option<&'a mut dyn Authorizer> }
Access::open(scopes) -> Access<'static>                                   // no authorizer
Access::connect(scopes, principal, &mut authorizer) -> Result<Access, String>   // asks scope(principal); Err refuses the connection
pub fn handle_with(db, env, &mut Access, body, models) -> (Option<String>, After)
```

Order inside one `tools/call`: sign-in scope check, argument checks, `check` (for a note, after finding it), the tool, `commit`
(writes only, inside the write's transaction), `settle`. `settle` is called once for each request that had at least one allowed
`check`: `Effect` when the tool finished, `NoEffect` when it failed, when a later `check` of the same call was denied, or when `commit`
refused. A call whose first `check` was denied is never settled. `memory_answer` calls `allow_result` for each note it would
offer, found by any route, before the note is used.

A tool failing after an allowed `check` returns the tool's own error. A denial returns `Not allowed: <reason>`.

## Scope in a call

`memory_search`, `memory_item`, `memory_export`, `memory_answer` accept `scope` in their arguments. The effective scope is the
connection's scope narrowed by the call's: a list on one side is kept, on both sides the common entries. A note outside it is
not found (`memory_item`, `memory_update`, `memory_forget` answer "No note with that key"), is not in an export page, takes no
place in a search's limit and is not counted. An unknown key inside `scope`, or a list that is not a list of texts, is an error.

The field is named `scope`. A gateway that sends it under another name must rename it: an unrecognised argument is ignored, so an old
name would silently limit nothing. The connection's scope from `scope(principal)` is the enforcement; the call's `scope` can
only narrow it.

## Cloudflare host

The object's wasm is synchronous, so the authorizer is asked first and the call then runs with the answers (`hosts/cloudflare/authz.mjs`).
Configure one of:

- service binding `SMRITI_AUTHORIZER` (its `fetch` is called with `https://authorizer/<path>`), or
- `SMRITI_AUTHORIZER_URL` (base URL) and optionally the secret `SMRITI_AUTHORIZER_TOKEN` (sent as `Authorization: Bearer`).

All calls are `POST`, JSON in and out, 5 s timeout. `principal` is the OAuth user or client id, or `api-token` for the static bearer.

| Path | Request | Response |
|---|---|---|
| `/scope` | `{"principal"}` | `{"subjects"?: [..], "kinds"?: [..]}`; an error or timeout refuses the connection (HTTP 403) |
| `/check` | `{"request_id","principal","action","target":{"kind","subject","id"}}` | `{"decision":"allow"}` or `{"decision":"deny","reason"}`; any other answer or failure is a deny |
| `/filter` | `{"request_id","principal","action":"memory_answer","targets":[{"id","kind","subject"}]}` | `{"allow":[id,..]}`; a failure lets none through |
| `/settle` | `{"request_id","effect":"effect"\|"no_effect"}` | any 2xx. Sent after the call, retried once; an authorizer must expire an unsettled request |

Per message the host does: `/scope`; a dry run that lists what the message would check (nothing is read or written); `/check` for each;
for `memory_answer`, the candidate list, `/filter`, and the prompt built from the allowed notes only; the call itself with those
answers (a check nobody answered is refused); `/settle` for each allowed request. The request id on the wire is the host's own,
chosen per check.

## One transaction for check, charge and effect

Question: can the store's Durable Object run the authorizer's check and charge in the same storage transaction as the write?

- **Rust seam (built, tested):** a write tool runs inside `Db::transaction`, and `Authorizer::commit` is called inside it after the
  write. An authorizer that keeps its ledger in the same `Db` writes the charge there; an `Err` rolls the note back with it. The test
  `settle_is_no_effect_on_failure_and_a_failed_commit_undoes_the_write` shows the note and the charge row go together or not at all.
  A Durable Object's `transactionSync` nests, as the native SQLite savepoint does, so the same seam works in the object's wasm if the
  authorizer is Rust code linked into that wasm and its ledger tables are in the object's SQLite.
- **Not possible through the HTTP or service-binding callback:** that authorizer is a separate service with its own storage; a network
  call cannot join the object's synchronous storage transaction (`transactionSync` cannot await). With it the sequence is check, then
  write, then settle, and a crash between them can leave a charge without an effect. The authorizer must expire unsettled charges.
- **What is needed to get the guarantee on Cloudflare:** the authorizer's ledger and policy state in the same object's SQLite, with
  its check and charge as synchronous code (linked into the wasm, or a JS callback run in the same object) called from `commit`.
  The wasm host does not yet link one: `hosts/cloudflare/wasm` builds `Decided` (answers fetched beforehand), not a ledger. `erase` has no
  `commit` (it destroys the store).

## Not covered

- `memory_search` and `memory_export` are limited by scope but do not call the per-result filter; a rule finer than subject and kind
  needs `memory_answer`'s filter or a gateway check on the reply.
- The brain's pages, facts and people carry no subject; a limited connection does not get them, and `memory_answer` omits compiled
  pages and disagreements when a scope or authorizer is in play.

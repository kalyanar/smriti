# SPEC-DEPLOY: running Smriti yourself

Smriti is a personal memory store. A person runs one on their own Cloudflare account (one command) or on their own machine (one program), then
connects any agent (Claude Code, Claude Desktop, Cursor, scripts) over MCP. What the store keeps and how it answers
is BRAIN.md; this file is only how it is hosted and reached.

## 1. Two hosts, one tool layer

`crates/smriti-mcp` is the only place the tools, their argument checks and the MCP JSON-RPC messages live. It sits
over `smriti-memory` (notes feature: FTS5 plus supersede and forget states) through the `Db` port and has no I/O.

| | Local | Cloud |
|---|---|---|
| Program | `smriti serve` (`crates/smriti-server`), one binary | `hosts/cloudflare`: a Worker, plus one SQLite Durable Object per person running `smriti-mcp` as wasm |
| Store | one SQLite file (rusqlite, WAL, `secure_delete` on) | the object's own SQLite (`ctx.storage.sql`) |
| Transports | MCP Streamable HTTP (`POST /mcp`, 127.0.0.1 by default) and stdio (`smriti stdio`) | Streamable HTTP at `/mcp` |
| Sign-in | bearer token (section 3) | OAuth 2.1 (section 3), plus an optional static API token for scripts |
| Deploy | `cargo install --path crates/smriti-server` | `npm install && npx wrangler secret put SMRITI_OWNER_SECRET && npx wrangler deploy` |

The wire is the stateless subset of MCP: `initialize`, `ping`, `tools/list`, `tools/call`, with JSON replies (no
session id, no server-initiated stream; `GET /mcp` answers 405, which the spec allows). The official Rust SDK
(`rmcp`) was checked and not used: it is built on tokio and axum, so it cannot be the one copy the wasm object also
runs, and two protocol copies would drift. The official Python SDK is the conformance test (section 7).

### 1.1 Parity (cloud and local Smriti match)

Two kinds of run. **Same runtime** (`parity.sh`: local binary against Worker on workerd, one model stub): exact, including
the order and score of every hit. **Cross runtime** (`parity.py --cross`: the same embedding model run by Ollama and by
Workers AI, or two chat models): near ties may flip because the two runtimes do not produce bit-identical vectors. Hits are
compared as tiers: hits whose scores are within 0.01 of each other form one tier in any order, tiers must be in the same
order, and the set of hits must be equal. Answers are compared by whether they were recorded and which notes they cite,
not by wording.

One rule: **no logic lives in `worker.mjs` or the server binary beyond transport, sign-in, the model HTTP call and the
timer.** Tools, argument checks, search, the similarity floor, the vector scale, erase, backfill steps and re-embed are
`smriti-mcp` and `smriti-memory`, so the hosts cannot drift. `proofs/parity.sh keyword|semantic|outage` starts both
hosts on fresh stores and runs `proofs/parity.py`, which sends the identical calls through the official MCP SDK and
fails on any difference in `tools/list`, results (order and scores of search hits included), or error text; it then
checks that an idle store makes no model call, no CPU use and no alarm.

| Feature | Local | Cloud | Parity proof |
|---|---|---|---|
| remember, search (keyword), item, update, forget (all versions), export (paged), erase | yes | yes | `keyword`: 49 steps, 0 differences |
| Tool list, schemas, annotations, error texts, scopes | yes | yes | same run |
| Sign-in | bearer token | OAuth 2.1 (+ optional static token) | differs by design; both reach the same tools |
| Embedding role: URL / Ollama | yes | yes (URL) | `semantic`, `outage` |
| Embedding role: Workers AI binding | n/a | wired, not run (needs a real account) | none |
| Vector search, fusion, similarity floor, query cache | yes | yes (cache lives while the object is awake) | `semantic`: 57 steps, 0 differences |
| Re-embed on a changed model | yes (`reconcile` in the job; `smriti reembed`) | yes (alarm) | unit test; not in the parity script yet |
| Backfill job when the model was down | background task | alarm | `outage`: findable by meaning after the model returns, both |
| Idle: no model call, CPU or alarm | yes | yes | 12 s idle check in `parity.sh` |
| Chat role (URL / Ollama; Workers AI binding on the cloud) and `memory_answer` with its cite and number check | yes | yes (URL run; binding wired, not run) | `semantic`: 63 steps, 0 differences, 6 answer cases incl. refusals |
| Brain slice 1: notes become events, people found by name, pages that cite their notes, profile (rules, no model); `memory_pages`, `memory_people`; `memory_answer` also cites a named person's page | yes (a background thread) | yes (an alarm, only while the cycle is queued) | all three modes: 59-76 steps, 0 differences |
| Facts, takes, contradictions (the brain's model phases through the chat role); `memory_facts` | yes | yes (one unit per alarm) | `semantic`, `outage`: 0 differences; live on gemma: 9 facts from 6 notes |
| Chat import (`memory_import_chat`: WhatsApp export, senders mapped to people, 500 messages per call, idempotent) | yes | yes | all three modes: 63, 80, 83 steps, 0 differences; not run live yet |
| No-thinking settings per chat model (`chat_extras`) | yes | yes | local: Ollama qwen3; live: gemma (latency p50 826 ms, p95 2.3 s over 20 answers vs 5.5 s and 19 s before) |

## 2. Tools

Every result carries the note's `key`, its cite. A stored note is data: tool descriptions say so, and nothing in a
note is ever executed.

| Tool | Scope | What |
|---|---|---|
| `memory_search {query, limit?, scope?, since?, until?, time_of_day?}` | read | BM25 keyword search over live notes (limit at most 10). No vectors unless a host adds an embedder |
| `memory_item {key, scope?}` | read | one note by key, with its state and whether it was replaced |
| `memory_export {after?, limit?, scope?, since?, until?, time_of_day?}` | read | notes in id order, a page at a time (cursor `after`; at most 200); live and replaced, never forgotten |
| `memory_answer {question, include_unverified?, scope?}` | read | one chat-model call over the best 6 notes; the answer must name the notes it rests on and may state no number they lack, else the result is `recorded:false` (not a guess). No note matches: no model call. Needs the chat role |
| `memory_remember {text, kind?, subject?, at?, author?, label?, origin?, notes?}` | write | one note (or up to 100 as `notes`); returns its key. `subject` says whose note it is. No model call at write time |
| `memory_update {key, text?, label?}` | write | replaces a note (old version kept as history under the same chain, `<key>:vN` for the new); `label` alone changes the label of every version and keeps the key |
| `memory_forget {key}` | write | forgets the note and every older version of it: bodies emptied, out of the index, key kept as a tombstone; what was copied or derived from it (event quotes, facts, pages, people only it named) is destroyed too |
| `memory_erase {confirm}` | admin | destroys the whole store; `confirm` must be `erase everything`; see section 5 |

The README lists every argument. Also served (see `tools/list` for the schemas): `memory_facts`, `memory_pages`, `memory_people`, `memory_person`, `memory_resolve`, `memory_import_chat`.

`tools/list` shows a client only the tools its scopes allow. Not here: per-client grants and a same-client rule.
One person owns one store; every authorised client may change any note.

A host can mark notes (`author`, `label`, `origin`) and limit what a connection reads with `scope.any_of`; derived content follows its
source notes, ordered by `SMRITI_LABEL_ORDER` (docs/HOOKS.md, "Labels and the scope filter").

## 3. Sign-in

- **Cloud: OAuth 2.1 as the MCP authorization spec describes**, served by `@cloudflare/workers-oauth-provider` 1.5.0
  (protected-resource and authorization-server metadata, PKCE, resource-bound tokens, Client ID Metadata Documents,
  dynamic registration, refresh rotation). The owner is set at first deploy: the person runs
  `wrangler secret put SMRITI_OWNER_SECRET`; the consent page asks for it, so only the person can approve a client.
  Scopes `smriti:read`, `smriti:write`, `smriti:admin`: the consent page shows what the client asked for and the person ticks what it gets (read is always included).
  Without the secret set, the Worker refuses every approval. Optional `SMRITI_API_TOKEN` (secret) is a static bearer
  with read and write scope for clients that cannot do OAuth; unset by default, so there is none.
- **Local: a bearer token** from `SMRITI_TOKEN`, else a file `<db>.token` made on first run (mode 0600), compared in
  constant time. Binds 127.0.0.1; a request whose `Origin` is not loopback is refused (DNS rebinding). stdio has no
  token: the program that starts it owns it. A non-loopback bind needs `--allow-remote` and says so on start.

## 4. Models: one setting per role, and background work in the host

There is no external workflow engine. Smriti's own host runs its background work: indexing, re-embedding, the enrichment
cycle (`brain::enrich`, job state in `smr_cycle` and `smr_enrich_job`, BRAIN.md), cited answers and chat
import. **Cloud:** the object's alarm, set only while a job is queued and cleared when the queue is empty, so an idle
store never wakes. **Local:** one background task inside `smriti serve`, doing nothing when the queue is empty. Every
step is bounded (a batch of rows and a model call cap per wake), resumable from the job row, and never on a request path.

Each role is its own setting: **off** (default), **a URL and key the person brings** (any OpenAI-compatible endpoint,
`SMRITI_<ROLE>_URL`, `_KEY`, `_MODEL`), **Cloudflare Workers AI in their account** (an `[ai]` binding, model named in
`SMRITI_<ROLE>_MODEL`; cloud only), or on a local host **Ollama** (its OpenAI-compatible URL). Roles:

| Role | Used for | Off means |
|---|---|---|
| `EMBED` | vectors for search and re-embedding | keyword (BM25) search only |
| `CHAT` | facts, contradictions, profiles and cited answers (`memory_answer`) | notes are stored and found, nothing is derived |
| `TAG` (B7 head) | optional tagging head on notes | off by default; never needed |

What works at each level:
- **No model.** remember, search (keyword), get, update, forget, export, erase, chat import (messages and people stored
  and found by keyword; no pages or facts built).
- **Embeddings only.** The same, plus vector search fused with keyword (reciprocal rank fusion). Existing notes are
  embedded by the alarm-driven backfill (`missing_vectors`); changing the model re-embeds, never mixing vectors.
- **Embeddings plus a chat model.** Also facts and pages from chat import, contradictions flagged for the person,
  profiles, and `memory_answer` (cites, "not known" when the store does not hold it).

Cost per month for a light user on Workers AI (about 30 notes a day, 100 answers a month, list prices I remember:
embeddings about US$0.01 per million tokens, an 8B chat model about US$0.05 in and US$0.40 out per million; **verify
against the current price page before quoting**): embeddings about US$0.01, facts about US$0.05, answers about
US$0.01, so **under US$0.10 a month**, and inside Workers AI's daily free allowance. A WhatsApp import of 50,000
messages is a one-off of roughly US$0.30 to US$1 for facts. No model means US$0.

Chat import (BRAIN.md) is a tool the person's agent or an HTTP upload calls
(`memory_import_chat`, `POST /import`): the export is parsed, messages become events and people, a job row is queued and
the host's alarm or task runs the enrichment cycle.

**Status (0.5).** Built and on both hosts: the tools above, the three model roles (embed, chat, brain) with their per-role URL, model and key,
the brain, `memory_answer` with its number check, chat import, and the hook chain. The roles' proofs are in `proofs/` and `docs/RESULTS.md`; a model
call is only as good as the model you point it at (a local stub proves the wiring, not quality).

## 5. Erase and export

- **Export**: `memory_export` pages (also `smriti export` writes JSON lines). A page reads at most 200 rows.
- **Move**: the whole store (every table's rows; the keyword index is made again) as JSON lines in pages. Local: `smriti move-out FILE`,
  `smriti move-in FILE`. Cloud: `POST /v1/admin/export-store` with `{"table":0,"offset":0}` gives `{"lines":[..],"next":{..}|null}`;
  `POST /v1/admin/import-store` with `{"lines":[..]}` takes a page (both: owner secret; `?store=NAME` for a named store). Pages go in
  order into an empty store. Nothing may write to a store while it is moved. Each page imports whole or not at all; after a failed move
  erase the target and start again. The file holds everything the store knows: keep it private.
- **Many stores**: a call bearing the static token may name a store with `x-smriti-store` (both hosts); each is its own SQLite.
- **Cap**: `SMRITI_DAILY_EXTRACTIONS=N` (default off) bounds brain model calls per store per UTC day; past it notes are stored and found,
  and the cycle waits for the next day.
- **Erase**: `memory_erase` (and `smriti erase --yes`) drops every memory table. Local then runs `VACUUM` and a WAL
  truncate, with `secure_delete` on so freed pages are zeroed. Cloud then calls `storage.deleteAll()` on the object.
  After it nothing of the notes is readable; the OAuth records are not touched (use `wrangler delete` to remove the
  account's copy of everything). `memory_forget` is the per-note erase.

## 4a. The brain over one person's own store (slice 1)

The library's cycle (`brain::enrich`) was first written for a chat between several people. `brain::own` is the generic entry over that same
code, and it changes none of it (`cargo test -p smriti-memory --all-features` is the proof):

- **Input.** One entry point, `own::ingest`, turns a note (later a chat-export message or a document part) into a brain
  event from `person:me` with the note's own time. `memory_remember` and `memory_update` call it.
- **People.** The owner is `me`. People found by name are rows of `smr_person`: a rule (`own::find`) takes capitalised
  words that do not start a sentence and are seen twice in the newest 100 events (days, months and a few sentence
  openers are skipped). They are proposals, not facts. An export's senders map by name (`own::map_sender`); `own::merge`
  joins two people and keeps the merged name as an alias. Roles, held messages and the review queue belong to
  the multi-person layer and are never created here.
- **Cycle.** Triage, entities and pages by rules, no model: pages cite their notes. It runs only after a write: locally in
  the background thread, in the cloud as a Durable Object alarm set only while the cycle is queued. An idle store runs
  nothing. `SMRITI_BRAIN=off` turns it off.
- **Models.** `own::step` takes the chat model id or `None`; the standalone hosts will pass their configured chat model
  to the model phases (facts, takes, contradictions) in slice 2.
- Known rough edges: the person pages say "named in N messages of others", the owner's page has a legacy slug, and the people rule misses names that appear once and mistakes some capitalised words for names.
- Size: the cloud wasm grew from 218 KB to about 660 KB with the brain, the model phases and chat import (under the 1 MB target; the deployed upload, measured with `wrangler deploy --dry-run`, is 1,017,308 bytes, 348,206 bytes gzipped, with the OAuth library).
- Names: the library has no name discovery (a host with a relations graph may supply them). A name the facts phase reads and the people on record do
  not know becomes a person to confirm (`own::propose`); it then goes through the alias book. Small models mislabel the owner as the
  subject, so some names are missed. A self-store keeps a fact whose date the note does not say (the date is dropped). Thinking is off for every chat call (`chat_extras`).
- Cloud runner: the cycle is a Durable Object alarm chain, one step or one model unit per alarm, re-armed inside the handler with a
  direct `setAlarm` (a `getAlarm()` check there ended the chain on the deployed host). `parity.sh` simulates that host behaviour so a
  regression fails locally. The last alarm sets no timer.

## 6. Budgets

- Search p95 under 100 ms on the cloud (server time inside the object, local workerd measure) and under 50 ms locally,
  on a 5,000-note store.
- Idle store costs nothing: no cron, no alarm, no timer, no keep-alive. Nothing runs until a request arrives. Tables are
  created once per activation.
- A model call is separate from store time: `Server-Timing` reports `store;dur` and `model;dur`. The 50 ms local and
  100 ms cloud search budgets are store time. Query embeddings are cached (256, in memory).
- Vector scan limit: brute force over every 1024-d int8 vector, native, store time only: 10,000 notes p50 4.8 ms / p95
  5.3 ms; 50,000 notes p50 28.9 / p95 29.4 ms (`crates/smriti-mcp/examples/scan_bench.rs`). Cloud (workerd, local, a
  stub model, vectors inserted by the proof): 10,000 notes p50 15 ms / p95 19 ms store time (round trip p50 35 ms);
  the library's earlier workerd figures are about 10 ms at 10,000 and 41 ms at 50,000. About 50,000
  notes per person is the limit; beyond it an ANN index or a keyword prefilter is the next step (not built).
- No read on a request path grows with history: search reads at most the depth the crate caps (50 per leg) and 10 rows;
  forget reads the versions of one note by key range; export pages by id.
- Cloud wasm size reported in the proof; target under 1 MB uncompressed (the notes feature only; no household, time,
  planner or brain code).
- Model calls: 0 on every tool at the no-model level; with roles set, one per background step, never on a search. An alarm is set only while jobs are queued.

## 7. Proofs (local only, no real account)

`proofs/mcp_proof.py` runs the official `mcp` Python SDK (2.4.0) through remember, search, get, update, forget, export and
erase against: `smriti serve` (HTTP, bearer), `smriti stdio`, and the Worker on `wrangler dev --local` (workerd on the
machine) with the full OAuth 2.1 sign-in (discovery, dynamic registration, PKCE, consent with the setup secret, token),
plus a wrong secret refused. They never touch a real Cloudflare account.

Measured on an aarch64 dev machine, 5,000 synthetic notes, 10-result searches, 280 samples after warm-up:

| | search server time p50 / p95 | round trip through the SDK p50 / p95 |
|---|---|---|
| local HTTP (`smriti serve`) | 2.4 / 2.5 ms | 3.7 / 4.5 ms |
| Worker on local workerd | 4 / 4 ms (workerd's clock steps in whole milliseconds) | 22.8 / 27.9 ms (includes the dev proxy; no network) |

Cloud wasm: 187,564 bytes (76,296 gzip) for the whole object module. Local binary: 1.7 MB (SQLite bundled).
Both are inside section 6's budgets; a real edge adds the network round trip, which a local run cannot show.

## 8. Not included

No gate chain, no household roles, no per-client grants. One person's store.

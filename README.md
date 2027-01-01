# Smriti

**Your personal memory, shared by all your agents. Any agent connects over MCP: Claude Code, Claude Desktop, ChatGPT, Cursor or your own. Cheap, tiny and accurate.**

Smriti runs on your laptop as one 4.2 MB program, or in your own Cloudflare account as one Worker. No server of ours sits in
between, and nothing runs while you are idle.

> Status: early release. The tools and settings may still change.

## Why Smriti

One small Rust binary with SQLite inside. It runs on your own machine, or as a Cloudflare Worker in your own account. Against the
open-source Mem0 on the full LoCoMo benchmark (1,540 questions, same reader and judge):

| | Smriti | Mem0 (open source) |
|---|---|---|
| Load cost per 1,000 messages (LLM fact extraction) | about US$0.06 | US$0.081 |
| Cost per question (the reader's model call) | about US$0.0001 | about US$0.0001 |
| Accuracy (same reader and judge) | 71.8 to 73.2% | 72.5% (a tie) |
| Store for one conversation of 419 messages | 2.2 MB (1.5 MB with the brain off) | 3.9 MB |
| What you install | one 4.2 MB binary, SQLite inside | about 195 MiB of Python packages |

Smriti's figures were measured on a build before 0.7.0; how, and what to read with care, is under [Results](#results-locomo-1540-questions).
Sizes are under [Size](#size). Cost while idle is zero: no model call, no timer. Earlier LongMemEval runs (version 0.4) are in
[docs/RESULTS.md](docs/RESULTS.md).

## Size

Measured 31 December 2026 unless a date is given. MB and KB are decimal; MiB is 1,048,576 bytes. No embedding or language model is
counted for either system.

| | Smriti | Mem0 (open source) |
|---|---|---|
| Program to install | **4.2 MB**: one binary, SQLite inside, needs only the system C library | **195 MiB** of Python packages; 440 MiB with the text-processing extras; Python itself not counted |
| Cloudflare Worker | wasm 1.1 MB (419 KB gzipped); upload with its JavaScript 1.44 MB (497 KB gzipped) | not a Worker |
| Store, one conversation of 419 messages, brain on (notes and facts) | **2.2 MB** (stage E build, 29 December) | **3.9 MB** (24 December) |
| Store, the same conversation, brain off (notes and vectors) | **1.5 MB** | |

- **Program:** 4,214,680 bytes. `cargo build --release -p smriti-server` of 0.7.1, Rust 1.97.1, Linux on ARM64 (the release profile strips it).
  Other platforms will differ.
- **Worker:** `sh build-wasm.sh` (1,113,473 bytes), `gzip -9`, and `wrangler deploy --dry-run` for the upload. It is far under the free
  plan's size limit (64 MiB); the free plan's storage allowance is 5 GB.
- **Mem0:** size of a fresh Python 3.12.3 virtual environment after `pip install mem0ai==2.2.1 qdrant-client==1.20.1 openai` (3.77.0), minus
  an empty one (`du`). The extras are spaCy 3.8.21, `en_core_web_sm` 3.8.0 and fastembed 0.10.0, which the evaluation also installs.
- **Stores:** LoCoMo conversation `conv-26`, embeddings from Qwen3-Embedding-0.6B (1,024 dimensions) for both, database checkpointed.
  Mem0: `mem0ai` 2.2.1 with its local Qdrant and history database, facts extracted by `claude-haiku-5-5`. Smriti's brain-on store holds
  every message and 225 facts; the brain-off store was built with 0.7.1.

## Results: LoCoMo, 1,540 questions

Our own run, not an official leaderboard. LoCoMo's 10 conversations, question categories 1 to 4 (the adversarial category is left out),
all 1,540 questions in every row. Reader and judge: `claude-haiku-5-5` for every system, with the same two prompts. The same model
extracts facts for Smriti and for Mem0. Embeddings: Qwen3-Embedding-0.6B for both (hosted on Workers AI for Smriti, local CPU for
Mem0). Mem0 is the open-source `mem0ai` 2.2.1.

**Measured 25 December 2026 on the pre-0.7.0 build (stages C and E); 0.7.x adds features after this run and was not re-benchmarked.**

| | Smriti (`auto` read) | Mem0, `top_k` 10 |
|---|---|---|
| Accuracy, all 1,540 questions | **71.8 to 73.2%** (stages E and C) | **72.5%** |
| Reader prompt tokens per question | 691 to 693 | 656 |
| Load cost per 1,000 messages (LLM extraction) | about US$0.06 (0.058 to 0.060); hosted embeddings add about US$0.002 | US$0.081; local embeddings, US$0 |
| Reader cost per question | US$0.000102 to 0.000105 | US$0.000102 |

**It is a tie:** the paired difference is within ±2.3 points (95% interval), and against either Smriti build Mem0 is ahead in 5 of the
10 conversations. By category (Mem0 / stage C / stage E): multi-hop 63.1 / 57.4 / 56.0, temporal 74.8 / 75.1 / 73.8,
open-domain 44.8 / 40.6 / 36.5, single-hop 78.0 / 81.5 / 80.3.

**Read it with care.**

- Smriti's settings were chosen while looking at LoCoMo; Mem0 ran untuned. Mem0 used the same small model to extract, not its usual
  default, and was given an extra instruction to resolve dates, so these are not Mem0's published numbers.
- Each system was run once, and model sampling is not repeatable.
- Cost per question was not measured again for 0.7.1.

[eval/locomo/](eval/locomo/README.md) has the runner, the prompts, the settings and the per-question verdicts.

## What it does

- **Remember, search, update, forget.** Notes are found by meaning and by keyword. Keyword search works with no model at all.
- **Cited answers that do not guess.** `memory_answer` answers only from your notes, names the notes it used, and refuses
  any number the notes do not support. It recomputes sums, differences, percentages and date gaps from the cited notes before
  it lets a number through. When nothing supports an answer it says "not recorded".
- **The brain (on by default).** A background step reads new notes into dated facts, a page per person, and contradictions.
  - When a value changes ("increased to 10 mg from 4 August"), the old value is marked no longer current.
  - When two people disagree ("1 mg at night" against "2 mg"), Smriti says the notes disagree instead of picking one.
  - Advice from an AI assistant and bedtime stories are not stored as facts about you.
  - It runs within a daily budget and goes quiet when there is nothing new. `SMRITI_BRAIN=off` turns it off.
- **Erase means erased.** One call destroys the store; a new store starts empty.
- **Whose note, and what each agent may see.** Every note has a `subject` and a `kind`. A connection, a call (`scope`) or a hook
  can be limited to some subjects and kinds, and can only ever narrow.
- **Hooks and add-ons.** Allow, deny, rewrite, filter, audit or notify on every call, from a remote service in any language or from Rust in
  process; add your own tools next to the built-in ones. See "Hooks" below and [docs/HOOKS.md](docs/HOOKS.md).
- **Import and export.** WhatsApp chat exports and plain JSON lines in, JSON lines out; repeating an import adds nothing.
- **Same code, two hosts.** A laptop program (SQLite file) and a Cloudflare Worker with a Durable Object run the same tool code.

## Quick start (laptop, about 5 minutes)

You need Rust. Nothing else: no model, no account. Search then uses keywords; add `--ollama` later for meaning search and answers.

```sh
cargo install --path crates/smriti-server        # builds the `smriti` binary
mkdir demo && cd demo
smriti serve --db demo.db &                      # MCP at http://127.0.0.1:8787/mcp, bearer token in demo.db.token
sleep 1
TOKEN=$(cat demo.db.token)
call() { curl -s http://127.0.0.1:8787/mcp -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}"; echo; }
call memory_remember '{"text":"Meera prefers green tea over coffee","subject":"meera"}'
call memory_search '{"query":"tea"}'
kill %1
```

The same store over stdio, the way a desktop agent starts it (no port, no token):

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"quickstart","version":"1"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"tea"}}}' \
  | smriti stdio --db demo.db
```

[examples/quickstart.sh](examples/quickstart.sh) is this block as a script and is run by the example tests.

**Connect your agent.** Claude Code, in one line (other agents: [docs/CLIENTS.md](docs/CLIENTS.md)):

```sh
claude mcp add --transport http smriti http://127.0.0.1:8787/mcp --header "Authorization: Bearer $(cat demo.db.token)"
```

Without `--db` the store is `~/.smriti/smriti.db`. The server listens on loopback only (`--allow-remote` to change that, on purpose).
`smriti export` writes every note as JSON lines; `smriti import FILE` reads a WhatsApp chat export or those lines back (repeating it adds
nothing). The laptop and cloud versions run the same code and are checked against each other step by step (`proofs/parity.sh`).

## Deploy to Cloudflare (your own account)

Needs Node 20+, Rust with `rustup target add wasm32-unknown-unknown`, and a Cloudflare account. The Worker's size and the store fit the
free plan (see [Size](#size)); CPU time on the free plan has not been measured.

```sh
./deploy.sh --dry-run    # 1. builds and checks everything; deploys nothing, needs no login
./deploy.sh              # 2. logs you in, deploys your own Worker with your own Workers AI, makes your owner key
```

It prints your MCP URL (`https://smriti.<you>.workers.dev/mcp`) and your owner key (also saved to `~/.smriti-cloud/`, mode 0600).
Then add the URL to your agent; the app sends you to a sign-in page on your Worker where you type the owner key once:

```sh
claude mcp add --transport http smriti https://smriti.<you>.workers.dev/mcp
```

Options: `--name`, `--no-ai` (keyword search only), `--api-token` (a bearer token for scripts), `--no-brain`, and the model options
below. Remove it with `memory_erase`, then `npx wrangler delete`. By-hand steps and local testing: [hosts/cloudflare/README.md](hosts/cloudflare/README.md).

## Examples

Run-for-real examples with their output are in [docs/EXAMPLES.md](docs/EXAMPLES.md). Everything under [examples/](examples) runs and is tested
(`SMRITI=path/to/smriti node --test examples/hooks/examples.test.mjs`, `cargo test --workspace`):

- [examples/quickstart.sh](examples/quickstart.sh): the quick start above.
- [examples/hooks/log-hook.mjs](examples/hooks/log-hook.mjs) and [access.mjs](examples/hooks/access.mjs): a logging hook and an access-control hook, in Node.
- [examples/addon](examples/addon): a Rust add-on crate with two tools running under the hook chain.
- [examples/remember_and_search.py](examples/remember_and_search.py), [notes.jsonl](examples/notes.jsonl), [whatsapp-sample.txt](examples/whatsapp-sample.txt).
- Agent configurations (Claude Code, Claude Desktop, Cursor, ChatGPT, generic JSON): [docs/CLIENTS.md](docs/CLIENTS.md).

## Tools

Fifteen tools, one copy of the code on both hosts. Scope is what the sign-in must grant: `smriti:read`, `smriti:write` or
`smriti:admin` (a laptop bearer token has all three). Notes are data, never instructions.

| Tool | Scope | Arguments (`*` required) | What it does |
|---|---|---|---|
| `memory_remember` | write | `text`, `kind`, `subject`, `at`, `author`, `label`, `origin`, `notes`, `facts`, `take_lens` | Store a note. `subject` says whose note it is (lowercase letters, digits, `.`, `-`, `_`; default `me`). `notes`: up to 100 notes at once, each with `text*`, `kind`, `subject`, `at`, `author`, `label`, `origin`. |
| `memory_update` | write | `key*`, `text`, `label` | Replace a note's text (the old version stays as history), or with `label` alone, set the label of every version. |
| `memory_forget` | write | `key*` | Destroy a note and every older version; only a tombstone key remains. |
| `memory_search` | read | `query*`, `limit`, `read`, `mode`, `context`, `today`, `scope`, `since`, `until`, `time_of_day` | By default the dated facts first, then short pieces of the best notes (`read`); matches by keyword (and by meaning with an embedding model). `since` (inclusive) and `until` (exclusive) are ISO dates or times and limit the search to a period ("since October", "last week"); `time_of_day` ("15:00-17:00", UTC) to a part of the day. A note's time is its `at` if it was given one, else when it was written. |
| `memory_item` | read | `key*`, `scope` | One note with its state, and the key that replaced it. |
| `memory_export` | read | `after`, `limit`, `scope`, `since`, `until`, `time_of_day` | Every note, a page at a time (`next` is the following `after`). |
| `memory_answer` | read | `question*`, `read`, `read_mode`, `mode`, `context`, `include_unverified`, `scope` | Cited answer from your notes; "not recorded" when unsupported. Needs a chat model. |
| `memory_pages` | read | `slug`, `scope` | The brain's pages (people, you, a profile); with a slug, one page in full. |
| `memory_people` | read | `scope` | People the brain knows, with how many notes name each. |
| `memory_facts` | read | `limit`, `scope` | Facts read from notes, with quotes, and the contradictions found. |
| `memory_import_chat` | write | `text*`, `me`, `assistants`, `date_order`, `from_line`, `unit`, `window`, `overlap` | Import a WhatsApp export (500 messages per call; continue at `next_line`). |
| `memory_resolve` | write | `id*`, `side*` (`a`, `b`, `both`) | Settle a contradiction. |
| `memory_person` | write | `action*` (`confirm`, `remove`, `merge`), `person*`, `into` | Settle who is a person. |
| `memory_hint` | admin | `kind*`, `take_lens`, `instruction`, `only` | Tell the brain how to read notes of one kind. |
| `memory_erase` | admin | `confirm*` | Destroy the whole store. Needs the phrase `erase everything`. |

`scope` (on the read tools) is `{"subjects": [..], "kinds": [..]}`: it limits this one call and can only narrow what the connection may
see. Hooks can narrow it too, never widen it. A scope can also carry `any_of` rules over the author, subject, label and origin a host
sets on notes ([docs/HOOKS.md](docs/HOOKS.md#labels-and-the-scope-filter)). Add-on crates can add tools next to these ([docs/HOOKS.md](docs/HOOKS.md)).

## Configuration reference

**Commands** (`smriti help` prints them):

| Command | Flags | Does |
|---|---|---|
| `smriti serve` | `--db FILE`, `--addr HOST:PORT` (default `127.0.0.1:8787`), `--allow-remote`, `--ollama`, `--hooks FILE`, `--principal NAME`, `--client-header NAME` | MCP over HTTP at `/mcp` with a bearer token; `/health` reports the embedding model's state. |
| `smriti stdio` | `--db FILE`, `--ollama`, `--hooks FILE`, `--principal NAME` | MCP over stdin/stdout; no port, no token. |
| `smriti export` | `--db FILE` | Every note as JSON lines on stdout. |
| `smriti import FILE` | `--db FILE`, `--chat NAME`, `--day-first` / `--month-first` | Add a WhatsApp `.txt` export or a `smriti export` file. |
| `smriti reembed` | `--db FILE` | Embed every note again after changing the embedding model. |
| `smriti token` | `--db FILE` | Print the token file's path. |
| `smriti erase --yes` | `--db FILE` | Destroy the whole store. |

**Environment** (a laptop; on Cloudflare the same names are Worker variables or secrets):

| Variable | Default | Meaning |
|---|---|---|
| `SMRITI_DB` | `~/.smriti/smriti.db` | The store file (`--db` wins). |
| `SMRITI_TOKEN` | the file `<db>.token`, made on first run | The bearer token for `serve`. |
| `SMRITI_HOOKS` | none | The hook list: a file name, or the JSON itself when it starts with `[` (`--hooks` wins). |
| `SMRITI_HOOK_TOKEN_<ID>` | none | Bearer token sent to the remote hook whose `id` is `<ID>` (upper-cased, other characters `_`). |
| `SMRITI_PRINCIPAL` | `local` | Who the connection is, as hooks see it (`--principal` wins). |
| `SMRITI_CLIENT_HEADER` | `x-smriti-client` | Name of the request header that carries a caller's label (`--client-header` wins). |
| `SMRITI_EMBED_*`, `SMRITI_CHAT_*`, `SMRITI_BRAIN_*` | unset | `_URL`, `_MODEL`, `_KEY` for each model role: see "Choosing models". |
| `SMRITI_BRAIN` | on | `off` turns the brain off. |
| `SMRITI_EMBED_FLOOR` | off | The least similarity a vector hit needs, for example `0.3`. |

**What a read returns** (laptop environment, or Worker variables):

| Variable | Default | Meaning |
|---|---|---|
| `SMRITI_READ` | `auto` | `notes`, `facts` or `auto`; a call's `read` wins. `notes` is the behaviour before 0.7. |
| `SMRITI_FACT_BUDGET` | 1958 | Characters a `facts` or `auto` read returns. |
| `SMRITI_FACT_SHARE`, `SMRITI_LIST_SHARE` | 65, 85 | Percent of an `auto` budget for facts; the second when the question asks for a list or a count. |
| `SMRITI_ALIKE_COSINE`, `SMRITI_ALIKE_WORDS` | 100 (off) | Read a fact too like a better one after the different ones. |
| `SMRITI_RERANK`, `SMRITI_RERANK_TOP` | off, 60 | `workers-ai` or a URL: a cross-encoder reorders the best facts (laptop: `SMRITI_RERANK_ACCOUNT`, `SMRITI_RERANK_KEY`). |
| `SMRITI_FACT_OPS` | all | `add`: the brain only adds facts. |
| `SMRITI_SEARCH_MODE`, `SMRITI_CONTEXT_ROUNDS` | notes, 0 | For `notes` reads: `snippets`; neighbouring chat messages. |
| `SMRITI_DELETE_WEBHOOK_URL`, `_SECRET` | unset | [docs/DELETE-WEBHOOK.md](docs/DELETE-WEBHOOK.md). |

**`--principal`.** Hooks are told who is calling. On a laptop the answer is the principal: `local` unless you name it. Run one
`smriti serve` or `smriti stdio` per agent, each with its own `--principal`, and a hook can tell them apart reliably. Over HTTP a caller
may also send a label header, which reaches hooks as `client`:

**Header names.** Smriti reads and sends one custom HTTP header; every other header it touches is a standard one and is not configurable.

| Setting | Default | Purpose |
|---|---|---|
| `smriti serve --client-header NAME` or `$SMRITI_CLIENT_HEADER` | `x-smriti-client` | Request header whose value (1 to 128 printable characters) is sent to hooks as `client`. |

The label is chosen by the caller, so it tells agents apart in logs and quotas but is not proof of identity (the laptop has one shared token). The name must be an
RFC 7230 token, is matched case-insensitively, and standard names (`authorization`, `host`, `cookie`, `content-*` and so on) are refused at start.
Details: [docs/HOOKS.md](docs/HOOKS.md#header-names).

## Choosing models

Smriti works with no model (keyword search). Each job has its own model setting, on both hosts. Any role can be an
OpenAI-compatible endpoint (a URL and a key you bring; on a laptop the URL `ollama` means a local Ollama). On Cloudflare the
default is a Workers AI model in your own account.

| Role | Does | Settings (laptop environment, or Worker variables) | If unset |
|---|---|---|---|
| embed | meaning search | `SMRITI_EMBED_URL` / `_MODEL` / `_KEY` | keyword search only |
| chat | cited answers (`memory_answer`) | `SMRITI_CHAT_URL` / `_MODEL` / `_KEY` | no answers; notes are still stored and found |
| brain | reads notes into facts, pages and contradictions | `SMRITI_BRAIN_URL` / `_MODEL` / `_KEY` | uses the chat settings |
| brain switch | | `SMRITI_BRAIN=off` | on; off keeps search and cited answers |

A provider that rejects `response_format` or `temperature` with a 400 is handled without a setting: the call is retried once without the field it names, and the role remembers it.

So the brain can run on a cheap model while answers use a better one, or the reverse. On Cloudflare, `./deploy.sh` sets the
keys as Worker secrets:

```sh
./deploy.sh --chat-model @cf/meta/llama-3.1-8b-instruct --brain-model @cf/meta/llama-3.1-8b-instruct   # other Workers AI models
./deploy.sh --brain-url https://api.example/v1 --brain-model small-1 --brain-key-file ~/.keys/brain     # a model you bring
./deploy.sh --no-brain                                                                                  # no brain at all
```

Also `--embed-model`, `--embed-url`, `--chat-url`, `--chat-key-file`, `--embed-key-file`. A URL needs its model. Keys are read
from a file or typed at a hidden prompt, never taken from the command line or printed, and an existing key is kept when you run
it again. `smriti serve --help` lists the same settings for a laptop.

## Hooks

A hook is a listener that every call passes through, in list order. It can allow or deny the call, change what goes in (`before`),
join the write's own transaction (`in_txn`), trim what comes back (`after`), or react once the call is over (`done`, `error`).
An empty list changes nothing. Quick start with a remote hook (any language; this one is Node):

```sh
node examples/hooks/log-hook.mjs 8797 &        # logs each call as a JSON line, masks e-mail addresses, refuses memory_forget
echo '[{"id":"log","url":"http://127.0.0.1:8797"}, "audit"]' > hooks.json
smriti serve --hooks hooks.json                # laptop; a built-in is a plain string: "redact", "audit", "notify:<url>"
# Cloudflare: set the variable SMRITI_HOOKS to the same list, with "kind":"hook" on each remote entry
```

In Rust, in-process: `let mut chain = Chain::new("me"); chain.push(&mut RedactWrites);` then `handle_hooked(&mut db, &env,
&mut Access::open(Scopes::ALL), &mut chain, body, &mut models)`.

The first hook that denies stops the list, and every hook that had already allowed hears `done(no_effect)`, so no hook is left
waiting for a call that was refused. A hook can only narrow what comes back, never widen it. A remote hook cannot join the write's transaction;
an in-process one can. Read next: [docs/HOOKS.md](docs/HOOKS.md) (the reference), [docs/EXAMPLES.md](docs/EXAMPLES.md) (runnable
examples), [examples/hooks/sample-run.md](examples/hooks/sample-run.md) (a real run with its log) and [docs/DESIGN.md](docs/DESIGN.md).

## Access control with plain hooks

Smriti has no separate access-control feature: deciding who may see or change which notes is a job for hooks. `before` narrows the scope and
denies, `after` filters what comes back, `done` reports whether the call had an effect:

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

Over HTTP the same hook is `examples/hooks/access.mjs`: `/before` answers `{"verdict":"allow","scope":{"subjects":["ana"]}}` or a deny, and `/after`
returns the notes to keep. Targets, scopes and the order of calls are in [docs/HOOKS.md](docs/HOOKS.md) ("Targets and scope").

## What it costs

The Worker's size and storage fit Cloudflare's free plan. CPU time on the free plan has not been measured, and model calls
(Workers AI, or the provider you bring) have their own allowances and prices: check Cloudflare's current limits. A large chat import
is a one-off cost. An idle store costs nothing: no timer, no alarm, no model call. On a laptop it costs electricity, plus whatever
your model provider charges if you use a hosted model.

## Repository layout

- `crates/smriti-mcp`: the MCP tools, one copy that both hosts run.
- `crates/smriti-server`: the laptop host (`smriti serve`, `smriti stdio`).
- `hosts/cloudflare`: the Worker, the Durable Object and the wasm build.
- `crates/memory`: the store: notes, full-text and vector search fused by reciprocal rank, people, facts over time, the brain.
- `examples/`: runnable examples (a quick-start script, remote hook services in Node, a Rust add-on crate), each tested.
- `docs/`: [HOOKS.md](docs/HOOKS.md), [CLIENTS.md](docs/CLIENTS.md), [EXAMPLES.md](docs/EXAMPLES.md), [DESIGN.md](docs/DESIGN.md), [BRAIN.md](docs/BRAIN.md), [RESULTS.md](docs/RESULTS.md).
- `proofs/`: end-to-end checks, including the laptop-versus-cloud parity run and live checks against a deployed Worker.

```sh
cargo test --workspace --release
SMRITI=target/release/smriti node --test examples/hooks/examples.test.mjs
proofs/parity.sh
```

The evaluation: [eval/locomo/](eval/locomo/README.md).

## Credit

The open-loop rules and their fixtures are ported from GBrain (MIT, Copyright (c) 2026 Garry Tan). See THIRD_PARTY_NOTICES.

Parts of the fact extraction prompt and the fact scoring are adapted from Mem0 (Apache-2.0).

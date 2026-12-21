# Smriti

**Your personal memory, shared by all your agents. Any agent connects over MCP: Claude Code, Claude Desktop, ChatGPT, Cursor or your own. Cheap, tiny and accurate.**

Smriti runs on your laptop as one 3.8 MB program, or in your own Cloudflare account as one Worker. No server of ours sits in
between, and nothing runs while you are idle.

> Status: early release. The tools and settings may still change.

## Why Smriti

| | Smriti | Mem0 (open source) |
|---|---|---|
| Cost per question, measured¹ | **about US$0.003** | about US$0.092 |
| Time to load one conversation history, median¹ | **32 s** | 472 s |
| Store size for the same history¹ | **7.9 MB** | 10.8 MB |
| LongMemEval accuracy, same 50 questions¹ | 60 to 80%² | 66% |
| LongMemEval-S, all 500 questions, 3 runs³ | **72.5% ± 0.6** | not run |
| Cost while idle | **0 model calls, 0 wake-ups** | depends on your hosting |
| What you run | one 3.8 MB binary, or one Cloudflare Worker (348 KB gzipped) | a Python service, a vector store and an LLM |
| Where your notes live | your laptop or your own Cloudflare account | wherever you host it |

¹ Our own run, same conversations, same questions, same answer model (gpt-4o-mini) and judge (gpt-4o), LongMemEval
50-question stratified pilot, Smriti with the brain off. Mem0's cost is high because it calls the model on every note it adds.
² Smriti search plus a plain reader scored 80%; Smriti's own cited answers scored 60 to 76% across reruns. Fifty questions
is a small sample: expect about ±5 points from run to run.
³ (Method and per-type results: [docs/RESULTS.md](docs/RESULTS.md).) All 500 questions of LongMemEval-S, 3 runs, gpt-4o-mini reader, gpt-4o judge, brain off. Smriti search plus a plain reader:
72.5% ± 0.6. Smriti's own cited answers (`memory_answer`, which refuses numbers it cannot verify): 64.2% ± 0.3.

Other systems publish higher LongMemEval scores from their own setups, often with stronger reader models. Those numbers
are not comparable with the table above. Smriti's aim is the best memory for the money, not the biggest model bill.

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

## Run your own

**On Cloudflare, one command.** Needs Node 20+ and Rust with `rustup target add wasm32-unknown-unknown`. A free Cloudflare
account is enough.

```sh
./deploy.sh              # logs you in, deploys your own Worker with your own Workers AI, makes your owner key
./deploy.sh --dry-run    # builds and checks everything, deploys nothing, needs no login
```

It prints your MCP URL (`https://smriti.<you>.workers.dev/mcp`) and your owner key (also saved to `~/.smriti-cloud/`, mode 0600),
and how to connect each app. Each app asks you to sign in on your Worker and type the owner key once. Options: `--name`,
`--no-ai` (keyword search only), `--api-token` (a bearer token for scripts), and the model options below.
Details: `hosts/cloudflare/README.md`.

**On a laptop, one program** (SQLite file in `~/.smriti/`):

```sh
cargo install --path crates/smriti-server        # builds the `smriti` binary
smriti serve                                     # no model: keyword search, remember, update, forget
smriti serve --ollama                            # with Ollama: meaning search, facts, pages, answers
smriti import examples/whatsapp-sample.txt       # add a WhatsApp chat export (or a notes.jsonl from `smriti export`)
claude mcp add --transport http smriti http://127.0.0.1:8787/mcp --header "Authorization: Bearer $(smriti token | xargs cat)"
```

The local server listens on loopback only, with a bearer token in `<db>.token`. `smriti stdio` serves a client that starts the
process itself. `smriti export` writes every note as JSON lines, and `smriti import FILE` reads a WhatsApp chat export or those
JSON lines back (repeating it adds nothing). The laptop and cloud versions run the same code and are
checked against each other step by step (`proofs/parity.sh`).

## Examples

Run-for-real examples with their output are in [docs/EXAMPLES.md](docs/EXAMPLES.md):

- Connect Claude Code, Claude Desktop or Cursor, ChatGPT, or any client over stdio.
- What to say to your agent, and the tool each phrase uses.
- Every tool as a raw `curl` call.
- Import a WhatsApp chat or a notes file with `smriti import`, and a Python script ([examples/](examples)).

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

The first hook that denies stops the list, and every hook that had already allowed hears `done(no_effect)`, so nobody stays charged
for a refused call. A hook can only narrow what comes back, never widen it. A remote hook cannot join the write's transaction;
an in-process one can. Read next: [docs/HOOKS.md](docs/HOOKS.md) (the reference), [docs/EXAMPLES.md](docs/EXAMPLES.md) (runnable
examples), [examples/hooks/sample-run.md](examples/hooks/sample-run.md) (a real run with its log) and [docs/DESIGN.md](docs/DESIGN.md).

## Write an authorizer

An authorizer is the older and narrower form: it decides who may see or change which notes. Implement `Authorizer` and wrap it:

```rust
struct OnlyAna;
impl Authorizer for OnlyAna {
    fn scope(&mut self, _principal: &str) -> Result<Scope, String> {
        Ok(Scope { subjects: Some(vec!["ana".into()]), kinds: None })        // what this connection may see at all
    }
    fn check(&mut self, _request_id: &str, _action: &str, t: &Target) -> Decision {
        if t.kind == "secret" { Decision::Deny("secrets are not for this client".into()) } else { Decision::Allow }
    }
    fn settle(&mut self, _request_id: &str, _outcome: Outcome) {}           // release a charge if there was one
    fn allow_result(&mut self, _request_id: &str, _action: &str, _t: &Target) -> bool { true }   // per note, for memory_answer
}
let mut access = Access::connect(Scopes::ALL, "client-1", &mut OnlyAna)?;   // or: chain.push(&mut authorizer(OnlyAna))
handle_with(&mut db, &env, &mut access, body, &mut models);
```

On Cloudflare, an entry with `"kind": "authorizer"` answers `/scope`, `/check`, `/filter` and `/settle`. Both forms are the same
thing underneath: `authorizer(a)` is a hook, and the old calls are mapped onto `before`, `in_txn`, `after` and `done`.
Subjects, scopes and the exact order of calls are in `docs/AUTHORIZER.md`.

## What it costs

At small use (about 30 notes a day and 100 answers a month), Cloudflare's free plan covers the Worker and the SQLite Durable
Object, and the notes and answers fit inside Workers AI's daily free allowance: about **US$0 to 0.10 a month** (an estimate;
check Cloudflare's current prices). A large chat import is a one-off cost. An idle store costs nothing: no timer, no alarm,
no model call. On a laptop it costs electricity, plus whatever your model provider charges if you use a hosted model.

## Repository layout

- `crates/smriti-mcp`: the MCP tools, one copy that both hosts run.
- `crates/smriti-server`: the laptop host (`smriti serve`, `smriti stdio`).
- `hosts/cloudflare`: the Worker, the Durable Object and the wasm build.
- `crates/memory`: the store: notes, full-text and vector search fused by reciprocal rank, people, facts over time, the brain.
- `proofs/`: end-to-end checks, including the laptop-versus-cloud parity run and live checks against a deployed Worker.

```sh
cargo test -p smriti-mcp
cargo test -p smriti-memory --all-features
proofs/parity.sh
```

## Credit

The open-loop rules and their fixtures are ported from GBrain (MIT, Copyright (c) 2026 Garry Tan). See THIRD_PARTY_NOTICES.

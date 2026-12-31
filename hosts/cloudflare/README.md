# Smriti on your own Cloudflare account

One Worker and, for you, one SQLite Durable Object that runs Smriti's tools as wasm. Spec: `../../docs/SPEC-DEPLOY.md`.
It costs nothing while idle: no cron, no alarm, nothing runs until a request arrives.

## Deploy, one command

```sh
./deploy.sh              # from the repository root or here: login, deploy with your Workers AI, owner key, connect instructions
./deploy.sh --dry-run    # builds and bundles only; deploys nothing, needs no login
```

Options: `--name NAME`, `--no-ai`, `--api-token`. It is the manual steps below, done for you (it never changes the checked-in config).

## Deploy by hand

You need Node 20+, Rust with the wasm target (`rustup target add wasm32-unknown-unknown`), and a Cloudflare account.

```sh
cd hosts/cloudflare
npm install
npx wrangler secret put SMRITI_OWNER_SECRET   # a long passphrase only you know; asked when you approve an agent
npx wrangler deploy                           # builds the wasm (build-wasm.sh), then publishes
```

The secret must exist before an agent can sign in (without it every approval is refused). `wrangler deploy` prints
your URL, for example `https://smriti.<you>.workers.dev`. Optional: `npx wrangler secret put SMRITI_API_TOKEN` makes a
static bearer (read and write) for scripts that cannot do OAuth; leave it unset otherwise. Optional too: a delete webhook
(`[vars] SMRITI_DELETE_WEBHOOK_URL` and `npx wrangler secret put SMRITI_DELETE_WEBHOOK_SECRET`) tells a URL which notes were
deleted; `SMRITI_DELETE_WEBHOOK_SERVICE` delivers through a service binding (needed when the receiver is another Worker on the same zone); see [docs/DELETE-WEBHOOK.md](../../docs/DELETE-WEBHOOK.md).

## Connect an agent

```sh
claude mcp add --transport http smriti https://smriti.<you>.workers.dev/mcp
```

The agent opens a sign-in page on your Worker, shows what it asks for (read, write, erase) and asks for your setup
secret. Claude Desktop, Cursor and any MCP client that speaks OAuth 2.1 work the same way from the URL alone. A script
that cannot use OAuth sends `Authorization: Bearer <SMRITI_API_TOKEN>`.

## Tools

`memory_search`, `memory_item`, `memory_export`, `memory_answer`, `memory_pages`, `memory_people`, `memory_facts` (read);
`memory_remember` (one note, or `notes` for up to 100 with dates), `memory_update`, `memory_forget`, `memory_import_chat`,
`memory_resolve`, `memory_person` (write); and, only for a client you approved with the erase scope, `memory_erase` (destroys the
object's storage).

## Cost levers (optional `[vars]`)

`SMRITI_SEARCH_MODE` / `SMRITI_ANSWER_MODE` (`notes` or `snippets`), `SMRITI_SNIPPET_CHARS`, `SMRITI_SEARCH_LIMIT`, `SMRITI_PROMPT_STABLE=1`, `SMRITI_IMPORT_UNIT` / `_WINDOW` / `_OVERLAP` / `_GAP_MIN`, `SMRITI_FUSION_KEYWORD` / `_VECTOR` / `_RRF_C`, `SMRITI_KEYWORD_MODE` / `_STOP`,
`SMRITI_QUERY_CACHE` (entries, 0 = off), `SMRITI_EMBED_BATCH`, `SMRITI_EMBED_DIMS` (changing it re-embeds every note) and
`SMRITI_EMBED_API_DIMS=1`. `SMRITI_READ` (`auto`, the default, `facts` or `notes`) says what a read is answered from; snippet mode and
neighbouring messages apply to `notes` reads. The others are off or unchanged when unset; the main README's cost section describes
each one and what it logs.

## Try it locally first (no account)

```sh
npx wrangler dev --local     # workerd on your machine; put SMRITI_OWNER_SECRET=... in .dev.vars
```

Remove everything: `memory_erase` first (wipes the data), then `npx wrangler delete`.

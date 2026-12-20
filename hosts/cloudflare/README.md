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
static bearer (read and write) for scripts that cannot do OAuth; leave it unset otherwise.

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

## Try it locally first (no account)

```sh
npx wrangler dev --local     # workerd on your machine; put SMRITI_OWNER_SECRET=... in .dev.vars
```

Remove everything: `memory_erase` first (wipes the data), then `npx wrangler delete`.

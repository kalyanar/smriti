#!/bin/sh
# Your own Smriti on your own Cloudflare account, in one command:   ./deploy.sh            (from a clone of this repository)
#   1. installs wrangler locally (npm), 2. logs you in to Cloudflare if you are not, 3. builds the wasm and deploys one Worker with
#   your own Workers AI (embeddings and chat), 4. makes your owner key and stores it as the Worker's secret SMRITI_OWNER_SECRET, and
#   5. prints the MCP URL and how to connect Claude, ChatGPT, Cursor and other MCP clients.
# Options: --name NAME   the Worker's name (default smriti; the URL is https://NAME.<your-subdomain>.workers.dev)
#          --no-ai       no Workers AI: notes are found by keyword only (no embeddings, no chat)
#          --api-token   also make a static bearer token (read and write) for scripts that cannot do OAuth
#          --dry-run     builds and checks everything, deploys nothing, needs no login and changes nothing in any account
#          --chat-model M  --embed-model M  --brain-model M   the model of a role (a Workers AI @cf/ name unless a URL is given). The brain
#                        reads notes into facts and contradictions; unset, it uses the chat model. Run again with the same options to keep them.
#          --chat-url U  --embed-url U  --brain-url U   an OpenAI-compatible endpoint for a role (needs that role's --...-model). Its key is
#                        read from --chat-key-file F (also --embed-key-file, --brain-key-file) or typed at a prompt (not shown), never taken
#                        from the command line or printed; it is stored as the Worker's secret and kept when you run this again.
#          --no-brain    no brain: search and cited answers still work, no facts or pages are built (SMRITI_BRAIN=off)
# Needs: Node 20+, and either Rust with the wasm target (rustup target add wasm32-unknown-unknown) or a ready smriti.wasm
# (SMRITI_WASM_FROM=/path/to/smriti_cloud.wasm). Nothing here ever prints or stores your key anywhere but your terminal and a 0600 file.
set -eu
cd "$(dirname "$0")"
NAME=smriti; AI=1; TOKEN=0; DRY=0; NOBRAIN=0
CHAT_MODEL=; EMBED_MODEL=; BRAIN_MODEL=; CHAT_URL=; EMBED_URL=; BRAIN_URL=; CHAT_KEYFILE=; EMBED_KEYFILE=; BRAIN_KEYFILE=
while [ $# -gt 0 ]; do
  case "$1" in
    --name) NAME=${2:?--name needs a value}; shift 2;;
    --no-ai) AI=0; shift;;
    --api-token) TOKEN=1; shift;;
    --dry-run) DRY=1; shift;;
    --no-brain) NOBRAIN=1; shift;;
    --chat-model) CHAT_MODEL=${2:?--chat-model needs a value}; shift 2;;
    --embed-model) EMBED_MODEL=${2:?--embed-model needs a value}; shift 2;;
    --brain-model) BRAIN_MODEL=${2:?--brain-model needs a value}; shift 2;;
    --chat-url) CHAT_URL=${2:?--chat-url needs a value}; shift 2;;
    --embed-url) EMBED_URL=${2:?--embed-url needs a value}; shift 2;;
    --brain-url) BRAIN_URL=${2:?--brain-url needs a value}; shift 2;;
    --chat-key-file) CHAT_KEYFILE=${2:?--chat-key-file needs a path}; shift 2;;
    --embed-key-file) EMBED_KEYFILE=${2:?--embed-key-file needs a path}; shift 2;;
    --brain-key-file) BRAIN_KEYFILE=${2:?--brain-key-file needs a path}; shift 2;;
    -h|--help) sed -n '2,/^# (SMRITI_WASM_FROM/p' "$0"; exit 0;;
    *) echo "unknown option $1 (see ./deploy.sh --help)" >&2; exit 2;;
  esac
done
case "$NAME" in *[!a-z0-9-]*|"") echo "the name is lower-case letters, digits and dashes" >&2; exit 2;; esac
# A value that goes into the generated config: no quotes, backslashes or line breaks.
safe() { case "$2" in *[\"\\]*|*'
'*) echo "$1 must not contain quotes, backslashes or line breaks" >&2; exit 2;; esac; }
for pair in "chat-model:$CHAT_MODEL" "embed-model:$EMBED_MODEL" "brain-model:$BRAIN_MODEL" "chat-url:$CHAT_URL" "embed-url:$EMBED_URL" "brain-url:$BRAIN_URL"; do safe "--${pair%%:*}" "${pair#*:}"; done
# An endpoint of your own needs the model name it serves.
[ -z "$CHAT_URL" ] || [ -n "$CHAT_MODEL" ] || { echo "--chat-url needs --chat-model" >&2; exit 2; }
[ -z "$EMBED_URL" ] || [ -n "$EMBED_MODEL" ] || { echo "--embed-url needs --embed-model" >&2; exit 2; }
[ -z "$BRAIN_URL" ] || [ -n "$BRAIN_MODEL" ] || { echo "--brain-url needs --brain-model" >&2; exit 2; }
say() { printf '%s\n' "$*"; }
need() { command -v "$1" >/dev/null 2>&1 || { say "missing: $1 ($2)"; exit 1; }; }

need node "install Node 20 or newer from https://nodejs.org"
need npm "comes with Node"
[ "$(node -p 'Number(process.versions.node.split(".")[0])')" -ge 20 ] || { say "Node 20 or newer is needed"; exit 1; }
if [ -z "${SMRITI_WASM_FROM:-}" ] && [ ! -f smriti.wasm ]; then
  need cargo "install Rust from https://rustup.rs, or set SMRITI_WASM_FROM to a built smriti_cloud.wasm"
  rustup target list --installed 2>/dev/null | grep -q wasm32-unknown-unknown || { say "run once: rustup target add wasm32-unknown-unknown"; exit 1; }
fi

say "==> installing wrangler (local, in hosts/cloudflare/node_modules)"
npm install --no-audit --no-fund --silent
WR="npx --no-install wrangler"

# The deploy config with your name and (optionally) no AI binding. The checked-in file is not touched.
CONF=.deploy.generated.toml
{
  sed -e "s/^name = \"smriti\"/name = \"$NAME\"/" wrangler.deploy.toml |
    if [ "$AI" = 1 ]; then cat; else awk '/^\[ai\]/{skip=1} /^\[vars\]/{skip=0} !skip' | grep -v '^SMRITI_\(EMBED\|CHAT\)'; fi
} > "$CONF"
# Settings of the roles go into [vars] (the last section): a name set here replaces the default's line.
setvar() { grep -v "^$1 = " "$CONF" > "$CONF.t"; mv "$CONF.t" "$CONF"; printf '%s = "%s"\n' "$1" "$2" >> "$CONF"; }
[ -z "$EMBED_MODEL" ] || setvar SMRITI_EMBED_MODEL "$EMBED_MODEL"
[ -z "$CHAT_MODEL" ] || setvar SMRITI_CHAT_MODEL "$CHAT_MODEL"
[ -z "$BRAIN_MODEL" ] || setvar SMRITI_BRAIN_MODEL "$BRAIN_MODEL"
[ -z "$EMBED_URL" ] || setvar SMRITI_EMBED_URL "$EMBED_URL"
[ -z "$CHAT_URL" ] || setvar SMRITI_CHAT_URL "$CHAT_URL"
[ -z "$BRAIN_URL" ] || setvar SMRITI_BRAIN_URL "$BRAIN_URL"
[ "$NOBRAIN" = 0 ] || setvar SMRITI_BRAIN off
trap 'rm -f "$CONF"' EXIT

if [ "$DRY" = 1 ]; then
  say "==> dry run: building and bundling, deploying nothing"
  sh build-wasm.sh
  $WR deploy --dry-run --outdir .dry-run -c "$CONF"
  say "==> settings this deploy would publish (no secrets):"; sed -n '/^\[vars\]/,$p' "$CONF"
  rm -rf .dry-run
  say "dry run ok: the Worker \"$NAME\" builds and bundles. Run ./deploy.sh (without --dry-run) to publish it to your account."
  exit 0
fi

if [ -z "${CLOUDFLARE_API_TOKEN:-}" ] && $WR whoami 2>&1 | grep -qi "not authenticated"; then
  say "==> logging in to Cloudflare (a browser window opens)"
  $WR login
fi

say "==> building and deploying \"$NAME\" to your account"
OUT=$($WR deploy -c "$CONF" 2>&1) || { printf '%s\n' "$OUT" >&2; exit 1; }
printf '%s\n' "$OUT" | tail -n 8
URL=$(printf '%s\n' "$OUT" | grep -o 'https://[A-Za-z0-9.-]*\.workers\.dev' | head -1 || true)

KEYFILE="${HOME}/.smriti-cloud/$NAME.owner-key"
if $WR secret list -c "$CONF" 2>/dev/null | grep -q SMRITI_OWNER_SECRET; then
  say "==> your owner key is already set on this Worker; keeping it (the copy made at first deploy, if it is on this machine, is $KEYFILE)"
  NEWKEY=""
else
  say "==> making your owner key"
  NEWKEY=$(node -e 'process.stdout.write(require("crypto").randomBytes(24).toString("base64url"))')
  printf '%s' "$NEWKEY" | $WR secret put SMRITI_OWNER_SECRET -c "$CONF" >/dev/null
  mkdir -p "$(dirname "$KEYFILE")"; chmod 700 "$(dirname "$KEYFILE")"
  ( umask 077; printf '%s\n' "$NEWKEY" > "$KEYFILE" )
fi
APITOKEN=""
if [ "$TOKEN" = 1 ] && ! $WR secret list -c "$CONF" 2>/dev/null | grep -q SMRITI_API_TOKEN; then
  APITOKEN=$(node -e 'process.stdout.write(require("crypto").randomBytes(24).toString("base64url"))')
  printf '%s' "$APITOKEN" | $WR secret put SMRITI_API_TOKEN -c "$CONF" >/dev/null
  ( umask 077; printf '%s\n' "$APITOKEN" > "${HOME}/.smriti-cloud/$NAME.api-token" )
fi

# The key of a role's own endpoint: from the file named, else typed (not shown) the first time; kept when the Worker has one already.
have_secrets=$($WR secret list -c "$CONF" 2>/dev/null || true)
setkey() { # ROLE URL KEYFILE
  [ -n "$2" ] || return 0
  key=
  if [ -n "$3" ]; then
    [ -r "$3" ] || { say "cannot read the key file $3"; exit 1; }
    key=$(tr -d '\r\n' < "$3")
  elif printf '%s' "$have_secrets" | grep -q "SMRITI_${1}_KEY"; then
    say "==> the $1 key is already set on this Worker; keeping it (give --$(printf %s "$1" | tr 'A-Z' 'a-z')-key-file to replace it)"; return 0
  elif [ -t 0 ]; then
    printf 'API key for the %s endpoint (typed, not shown; empty if it needs none): ' "$1" >&2
    stty -echo 2>/dev/null || true; IFS= read -r key || true; stty echo 2>/dev/null || true; printf '\n' >&2
  else
    say "==> no key given for the $1 endpoint (no terminal to ask, no key file): it is called without one"
  fi
  [ -z "$key" ] || { printf '%s' "$key" | $WR secret put "SMRITI_${1}_KEY" -c "$CONF" >/dev/null; say "==> $1 key stored as the Worker's secret"; }
}
setkey EMBED "$EMBED_URL" "$EMBED_KEYFILE"
setkey CHAT "$CHAT_URL" "$CHAT_KEYFILE"
setkey BRAIN "$BRAIN_URL" "$BRAIN_KEYFILE"

[ -n "$URL" ] || URL="https://$NAME.<your-subdomain>.workers.dev"
cat <<DONE

Your Smriti is live.

  MCP URL      $URL/mcp
${NEWKEY:+  Owner key    $NEWKEY
               (shown once here and saved to $KEYFILE, mode 0600. You type it on the sign-in page when you approve an app.)}
${APITOKEN:+  API token   $APITOKEN   (read and write, for scripts; saved next to the owner key)}

Connect an agent (each asks you to sign in on your own Worker, then you type the owner key):
  Claude Code     claude mcp add --transport http smriti $URL/mcp
  Claude Desktop  Settings > Connectors > Add custom connector > $URL/mcp
  ChatGPT         Settings > Connectors > Developer mode > Add > MCP server URL $URL/mcp (OAuth)
  Cursor          Settings > MCP > Add > type "streamable http", URL $URL/mcp
  A script        curl -s $URL/mcp -H 'authorization: Bearer <API token>' ... (needs ./deploy.sh --api-token)

Remove everything: ask an agent to run memory_erase (needs the erase approval), then: npx wrangler delete --name $NAME
DONE

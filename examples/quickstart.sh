#!/bin/sh
# The README quick start, run for real: `smriti serve` and `smriti stdio` on a throw-away store in the current directory.
#   cd "$(mktemp -d)" && sh /path/to/examples/quickstart.sh        (needs `smriti` on PATH, or SMRITI=/path/to/smriti)
# ADDR (default 127.0.0.1:8787) is the one thing the README does not show: it lets a test pick a free port.
set -eu
SMRITI=${SMRITI:-smriti}
ADDR=${ADDR:-127.0.0.1:8787}

# --- smriti serve ---
"$SMRITI" serve --db demo.db --addr "$ADDR" &
SERVER=$!
trap 'kill $SERVER 2>/dev/null || true' EXIT
for _ in 1 2 3 4 5 6 7 8 9 10; do [ -s demo.db.token ] && curl -sf "http://$ADDR/health" >/dev/null && break; sleep 0.5; done
TOKEN=$(cat demo.db.token)
call() { curl -s "http://$ADDR/mcp" -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}"; echo; }
call memory_remember '{"text":"Meera prefers green tea over coffee","subject":"meera"}'
call memory_search '{"query":"tea"}' | tee search.out
grep -q 'green tea' search.out
kill $SERVER; wait $SERVER 2>/dev/null || true

# --- smriti stdio (the same store; the client starts the process) ---
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"quickstart","version":"1"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"tea"}}}' \
  | "$SMRITI" stdio --db demo.db | tee stdio.out
grep -q 'green tea' stdio.out
echo "quickstart ok"

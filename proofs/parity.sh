#!/bin/sh
# parity.sh keyword|semantic|outage : starts a stub model, `smriti serve` and the Worker (wrangler dev --local) on fresh
# stores, runs parity.py against both, then checks that an idle store does nothing. Kills only the processes it started.
# Needs: LANE (scratch dir), SMRITI_BIN, SMRITI_WASM, PY (python with the mcp SDK). Local ports only; no real account.
set -u
MODE=${1:-keyword}
LANE=${LANE:?}; BIN=${SMRITI_BIN:?}; WASM=${SMRITI_WASM:?}; PY=${PY:?}
HERE=$(cd "$(dirname "$0")" && pwd); CF=$HERE/../hosts/cloudflare; RUN=$LANE/run/parity; mkdir -p "$RUN"
rm -rf "$RUN"/*; : > "$RUN/stub.log"; : > "$RUN/stub.log.models"
PIDS=""
# wrangler runs in its own session (setsid), so its pid is its process group: the whole group (npm, sh, node, workerd) is stopped on exit
stop() {
  for p in $PIDS; do kill "$p" 2>/dev/null; done
  if [ -s "$RUN/wrangler.pgid" ]; then G=$(cat "$RUN/wrangler.pgid"); /bin/kill -TERM -- "-$G" 2>/dev/null; sleep 2; /bin/kill -KILL -- "-$G" 2>/dev/null; fi
  WP=$(ss -ltnp 2>/dev/null | grep ':18788 ' | grep -o 'pid=[0-9]*' | head -1 | cut -d= -f2); [ -n "$WP" ] && kill "$WP" 2>/dev/null
  # nothing of this run may be left: no process in the group, no listener on the three ports
  sleep 1; LEFT=$(ss -ltn 2>/dev/null | grep -cE ':(18787|18788|18790) '); [ -n "${G:-}" ] && /bin/kill -0 -- "-$G" 2>/dev/null && LEFT=$((LEFT+1))
  [ "$LEFT" -gt 0 ] && echo "parity: WARNING $LEFT process(es) or listener(s) left after the run"; true
}
trap stop EXIT
SECRET="synthetic-setup-secret-$$"; echo "$SECRET" > "$RUN/secret"
EMBED=""
if [ "$MODE" != keyword ]; then
  python3 "$HERE/stub_openai.py" 18790 "$RUN/stub.log" & PIDS="$PIDS $!"; sleep 1
  EMBED="SMRITI_EMBED_URL=http://127.0.0.1:18790/v1 SMRITI_EMBED_MODEL=stub-embed SMRITI_CHAT_URL=http://127.0.0.1:18790/v1 SMRITI_CHAT_MODEL=stub-chat SMRITI_BRAIN_MODEL=stub-brain${NOBRAIN:+ SMRITI_BRAIN=off}"
fi
# local host
( cd "$RUN" && env SMRITI_TEST_OPS=1 $EMBED "$BIN" serve --db "$RUN/local.db" --addr 127.0.0.1:18787 > "$RUN/local.log" 2>&1 ) & LP=$!; PIDS="$PIDS $LP"
# cloud host
{ echo "SMRITI_OWNER_SECRET=$SECRET"; echo "SMRITI_SIM_PROD_ALARM=1"; echo "SMRITI_TEST_OPS=1"; for kv in $EMBED; do echo "$kv"; done; } > "$CF/.dev.vars"
( cd "$CF" && SMRITI_WASM_FROM="$WASM" setsid sh -c 'echo $$ > "$1"; exec npx wrangler dev --local -c wrangler.local.toml --port 18788 --persist-to "$2"' sh "$RUN/wrangler.pgid" "$RUN/wrangler-state" > "$RUN/cloud.log" 2>&1 < /dev/null ) &
timeout 120 sh -c "until grep -q 'Ready on' '$RUN/cloud.log' && ss -ltn | grep -q :18787; do sleep 1; done" || { echo "hosts did not start"; exit 2; }
# the local host listens before it probes the embedding model: wait until /health says the model is ready
[ "$MODE" != keyword ] && { timeout 60 sh -c "until curl -s http://127.0.0.1:18787/health | grep -q '\"embedding\":\"ready\"'; do sleep 1; done" || { echo "embedding model not ready"; exit 2; }; }
EXTRA=""; [ "$MODE" != keyword ] && EXTRA="--semantic"; [ "$MODE" = outage ] && EXTRA="$EXTRA --stub-ctl http://127.0.0.1:18790/ctl"
PARITY_STUB_LOG="$RUN/stub.log" PARITY_CLOUD_LOG="$RUN/cloud.log" "$PY" "$HERE/parity.py" --local http://127.0.0.1:18787/mcp --token-file "$RUN/local.db.token" --cloud http://localhost:18788 --secret-file "$RUN/secret" $EXTRA
RC=$?
# idle: nothing runs and no model is called while no request arrives
sleep 6  # the last write's cycle (a few steps) settles first
A=$(wc -l < "$RUN/stub.log"); C1=$(awk '{print $14+$15}' /proc/$LP/stat); L1=$(grep -c "alarm:" "$RUN/cloud.log"); sleep 12
B=$(wc -l < "$RUN/stub.log"); C2=$(awk '{print $14+$15}' /proc/$LP/stat); L2=$(grep -c "alarm:" "$RUN/cloud.log")
echo "idle 12 s: model calls $((B-A)), local cpu ticks $((C2-C1)), cloud alarm runs $((L2-L1))"
[ "$B" = "$A" ] && [ "$((C2-C1))" -le 1 ] && [ "$L1" = "$L2" ] || { echo "IDLE FAIL"; RC=1; }
# the brain reads notes with its own model and answers use the chat model, on both hosts (SMRITI_BRAIN_MODEL set for both)
if [ "$MODE" != keyword ]; then
  BM=$(grep -c '^brain ' "$RUN/stub.log.models"); BW=$(grep '^brain ' "$RUN/stub.log.models" | grep -vc ' stub-brain$'); AM=$(grep -c '^answer ' "$RUN/stub.log.models"); AW=$(grep '^answer ' "$RUN/stub.log.models" | grep -vc ' stub-chat$')
  echo "roles: brain calls $BM (wrong model $BW), answer calls $AM (wrong model $AW)"
  if [ -n "${NOBRAIN:-}" ]; then # NOBRAIN=1: SMRITI_BRAIN=off on both hosts: answers work, no brain call is made
    [ "$BM" = 0 ] && [ "$AM" -gt 0 ] && [ "$AW" = 0 ] || { echo "ROLES FAIL (brain off)"; RC=1; }
  else
    [ "$BM" -gt 0 ] && [ "$BW" = 0 ] && [ "$AM" -gt 0 ] && [ "$AW" = 0 ] || { echo "ROLES FAIL"; RC=1; }
  fi
fi
exit $RC

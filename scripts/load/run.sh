#!/usr/bin/env bash
# k6 load tests of the distribution API inside the compose network (ADR 0005, ADR 0011).
#
#   SCENARIO=ws-1000  1,000 sockets held for HOLD_S (default 120 s); targets of ADR 0005
#   SCENARIO=ws-ramp  steps of STEPS sockets (default "1000 2000 5000 10000 20000"), HOLD_S
#                     each (default 60 s), at a constant event rate; stops at the first step
#                     that breaks a service level and writes the connections x latency curve
#
# TARGET=gateway (Envoy, the real path; default) or api (straight to the API).
# FORMAT=mixed (half JSON, half binary; default), json or binary.
# EVENT_LOAD: matches x speed of the generator (default 3000, about 27 events/s). Each step
#   has its own generator round, long enough to cover the step: the speed comes from the step
#   length and the number of matches from EVENT_LOAD, so the event rate is the same in every
#   step. The sockets subscribe to that round's matches (their ids are known in advance), so
#   matches other runs left open on this machine do not count.
# CONTINUE=1 (ws-ramp): keep climbing after a latency service level breaks, stopping only on
#   errors or unrecovered gaps, to draw the whole curve on a machine that cannot meet the
#   latency targets (the Mac, ADR 0005).
# CLIENTS, PROFILES: load sportsbooks and distinct profiles among them (default 20 and 4).
# Writes docs/benchmarks/load/<scenario>-<target>-<UTC time>.json and prints a summary.
set -euo pipefail
cd "$(dirname "$0")/../.."

COMPOSE="${COMPOSE:-docker compose}"
SCENARIO="${SCENARIO:-ws-1000}"
TARGET="${TARGET:-gateway}"
FORMAT="${FORMAT:-mixed}"
EVENT_LOAD="${EVENT_LOAD:-3000}"
SEED="${SEED:-42}"
CLIENTS="${CLIENTS:-20}"
PROFILES="${PROFILES:-4}"
PER_VU="${PER_VU:-50}"
OPEN_RATE="${OPEN_RATE:-50}" # sockets opened per second
WARMUP_S="${WARMUP_S:-20}"   # from kick-off to the first socket
API_URL="${API_URL:-http://localhost:9200}"
OUT_DIR="docs/benchmarks/load"

case "$SCENARIO" in
  ws-1000) STEPS="${STEPS:-1000}"; HOLD_S="${HOLD_S:-120}" ;;
  ws-ramp) STEPS="${STEPS:-1000 2000 5000 10000 20000}"; HOLD_S="${HOLD_S:-60}" ;;
  *) echo "unknown SCENARIO=$SCENARIO (ws-1000, ws-ramp)" >&2; exit 2 ;;
esac
case "$TARGET" in
  gateway) WS_URL=ws://gateway:8000/ws; TOKEN_URL=http://gateway:8000/oauth/token ;;
  api) WS_URL=ws://distribution-api:9200/ws; TOKEN_URL=http://distribution-api:9200/oauth/token ;;
  *) echo "unknown TARGET=$TARGET (gateway, api)" >&2; exit 2 ;;
esac

work="$(mktemp -d)"
stop_file="$work/stop"
cleanup() {
  touch "$stop_file"
  [[ -n "${sampler:-}" ]] && kill "$sampler" 2>/dev/null || true
  [[ -n "${simulator:-}" ]] && wait "$simulator" 2>/dev/null || true # let the round end
  if [[ "${gateway_raised:-}" == 1 ]]; then
    $COMPOSE --profile api up -d --wait --force-recreate gateway >/dev/null 2>&1 || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

echo "stack: engine, API and gateway"
$COMPOSE --profile obs --profile engine --profile api up -d --wait \
  otel-lgtm pricing-engine distribution-api gateway >/dev/null
curl -fsS http://localhost:9100/health | grep -q '"model_version":"' \
  || { echo "engine has no model: run make train" >&2; exit 1; }
# A just-started API is still loading and reconciling its books: measure a settled one.
for _ in $(seq 1 120); do
  curl -fsS "$API_URL/stats" | grep -q '"reconciled":true' && break
  sleep 1
done
curl -fsS "$API_URL/stats" | grep -q '"reconciled":true' \
  || { echo "API never reconciled" >&2; exit 1; }
if [[ "$SCENARIO" == ws-ramp ]]; then
  # The gateway's connection cap (5,000 by default) would end the ramp, not the capacity.
  GATEWAY_MAX_CONNECTIONS=1000000 GATEWAY_MAX_CLIENTS=100000 \
    $COMPOSE --profile api up -d --wait --force-recreate gateway >/dev/null
  gateway_raised=1
fi

secret="$(openssl rand -hex 16)"
client_ids="$(uv run python scripts/load/provision_clients.py --clients "$CLIENTS" \
  --profiles "$PROFILES" --secret "$secret")"

# Memory and CPU of the services under test, every 2 s.
(
  while [[ ! -f "$stop_file" ]]; do
    now=$(date +%s)
    docker stats --no-stream --format '{{.Name}};{{.MemUsage}};{{.CPUPerc}}' \
      odds-sim-distribution-api-1 odds-sim-gateway-1 odds-sim-pricing-engine-1 \
      odds-sim-redpanda-1 $(docker ps -q --filter name=odds-sim-k6-run) 2>/dev/null \
      | sed "s/^/$now;/" >>"$work/stats.txt" || true
    sleep 2
  done
) &
sampler=$!

mkdir -p "$OUT_DIR"
started="$(date -u +%Y%m%dT%H%M%SZ)"
steps_done=()
broke=""
for conns in $STEPS; do
  ramp=$(((conns + OPEN_RATE - 1) / OPEN_RATE))
  # The round covers warm-up, token set-up, ramp, hold and a margin (a match is 90 minutes).
  round_s=$((WARMUP_S + 15 + ramp + HOLD_S + 15))
  speed=$((5400 / round_s))
  ((speed > 100)) && speed=100
  ((speed < 1)) && speed=1
  matches=$(((EVENT_LOAD + speed - 1) / speed))
  # The global trend samples one message in N per socket past 250 sockets (k6 CPU); every
  # message still counts in its socket's p99.
  sample_every=$(((conns + 249) / 250))
  run_id="load-$started-$conns"
  match_ids="$(uv run python -c "
import json, uuid
from feed_simulator.app.runner import MATCH_ID_NAMESPACE
print(json.dumps([str(uuid.uuid5(MATCH_ID_NAMESPACE, f'$run_id:{i}')) for i in range($matches)]))")"
  echo "step: $conns sockets via $TARGET, $FORMAT, ramp ${ramp}s, hold ${HOLD_S}s;" \
    "generator: $matches matches at ${speed}x"
  $COMPOSE --profile sim run --rm feed-simulator --matches "$matches" --speed "$speed" \
    --seed "$SEED" --run-id "$run_id" --json >"$work/simulator-$conns.json" 2>/dev/null &
  simulator=$!
  sleep "$WARMUP_S"
  curl -fsS -X POST "$API_URL/stats/reset" >/dev/null
  step_start=$(date +%s)
  set +e
  $COMPOSE --profile load run --rm \
    -e WS_URL="$WS_URL" -e TOKEN_URL="$TOKEN_URL" -e CLIENT_IDS="$client_ids" \
    -e CLIENT_SECRET="$secret" -e CONNS="$conns" -e PER_VU="$PER_VU" -e RAMP_S="$ramp" \
    -e HOLD_S="$HOLD_S" -e FORMAT="$FORMAT" -e MATCH_IDS="$match_ids" \
    -e SAMPLE_EVERY="$sample_every" \
    -e RESULT="/results/.k6-$conns.json" \
    k6 run -q /scripts/ws.js 2>"$work/k6-$conns.log"
  code=$?
  set -e
  curl -fsS "$API_URL/stats" >"$work/api-$conns.json"
  steps_done+=("$conns:$code:$step_start:$(date +%s):$matches:$speed:$sample_every")
  wait "$simulator" || true # the round ends: no match left open
  simulator=""
  if [[ $code -ne 0 ]]; then
    [[ -z "$broke" ]] && broke="$conns"
    [[ $code -ne 99 ]] && tail -20 "$work/k6-$conns.log" >&2 # 99 = a threshold failed
    hard=$(python3 -c "
import json, sys
m = json.load(open('$OUT_DIR/.k6-$conns.json'))['metrics']
bad = sum(m.get(k, {}).get('values', {}).get('count', 0) for k in ('ws_errors', 'unrecovered_gaps'))
print(1 if bad else 0)" 2>/dev/null || echo 1)
    if [[ "${CONTINUE:-0}" != 1 || "$hard" == 1 ]]; then
      break
    fi
  fi
done
touch "$stop_file"

out="$OUT_DIR/$SCENARIO-$TARGET-$started.json"
python3 scripts/load/report.py "$out" "$work" "$OUT_DIR" "$SCENARIO" "$TARGET" "$FORMAT" \
  "$EVENT_LOAD" "$CLIENTS" "$PROFILES" "$HOLD_S" "$OPEN_RATE" "${broke:-}" "${steps_done[@]}"
rm -f "$OUT_DIR"/.k6-*.json
[[ -z "$broke" || "$SCENARIO" == ws-ramp ]]

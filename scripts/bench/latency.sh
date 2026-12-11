#!/usr/bin/env bash
# Latency benchmark of the critical path inside the compose network (ADR 0001):
# feed simulator container -> Redpanda -> pricing engine -> Redpanda (acknowledged).
# Writes docs/benchmarks/latency-<UTC timestamp>.json with the engine's measurements,
# the run parameters and the host's memory state.
set -euo pipefail

COMPOSE="${COMPOSE:-docker compose}"
MATCHES="${MATCHES:-100}"
SPEED="${SPEED:-10}"
SEED="${SEED:-42}"
MINUTES="${MINUTES:-}"
ENGINE_URL="${ENGINE_URL:-http://localhost:9100}"
OUT_DIR="${OUT_DIR:-docs/benchmarks}"

$COMPOSE --profile obs --profile engine up -d --wait otel-lgtm pricing-engine >/dev/null
for _ in $(seq 1 60); do
  if curl -fsS "$ENGINE_URL/health" | grep -q '"model_version":"'; then break; fi
  sleep 1
done
curl -fsS "$ENGINE_URL/health" | grep -q '"model_version":"' || { echo "engine has no model: run make train" >&2; exit 1; }

echo "warm-up: 2 matches"
$COMPOSE --profile sim run --rm feed-simulator --matches 2 --speed 100 --minutes 4 --seed 1 >/dev/null 2>&1
curl -fsS -X POST "$ENGINE_URL/stats/reset" >/dev/null

echo "benchmark: $MATCHES matches at ${SPEED}x (seed $SEED)"
started=$(date -u +%Y%m%dT%H%M%SZ)
sim_args=(--matches "$MATCHES" --speed "$SPEED" --seed "$SEED" --json)
[[ -n "$MINUTES" ]] && sim_args+=(--minutes "$MINUTES")
simulator=$($COMPOSE --profile sim run --rm feed-simulator "${sim_args[@]}" 2>/dev/null)
sleep 3
stats=$(curl -fsS "$ENGINE_URL/stats")

mkdir -p "$OUT_DIR"
out="$OUT_DIR/latency-$started.json"
python3 - "$out" "$MATCHES" "$SPEED" "$SEED" "$started" <<PY
import json, subprocess, sys
out, matches, speed, seed, started = sys.argv[1:]
def run(cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True, timeout=10).stdout.strip()
    except Exception:
        return ""
report = {
    "started_utc": started,
    "commit": run(["git", "rev-parse", "--short", "HEAD"]),
    "params": {"matches": int(matches), "speed": float(speed), "seed": int(seed)},
    "path": "feed-simulator container -> Redpanda -> pricing-engine -> Redpanda ack (compose network)",
    "simulator": json.loads('''$simulator'''),
    "engine": json.loads('''$stats'''),
    "host": {
        "uname": run(["uname", "-sm"]),
        "memory_free": run(["sh", "-c", "memory_pressure 2>/dev/null | tail -1"]),
        "swap": run(["sh", "-c", "sysctl -n vm.swapusage 2>/dev/null"]),
    },
}
open(out, "w").write(json.dumps(report, indent=2) + "\n")
l = report["engine"]["latency"]
print(f"wrote {out}")
for k in ("event_to_publish_ms", "event_to_suspend_ms", "event_transit_ms", "engine_internal_ms", "publish_ack_ms"):
    p = l[k]
    print(f"  {k:<22} n={p['count']:<6} p50={p['p50']:.3f} p99={p['p99']:.3f} max={p['max']:.3f}")
print(f"  pricing_us             p50={l['pricing_us']['p50']} p99={l['pricing_us']['p99']}")
s = report["simulator"]["schedule_lag_ms"]
print(f"  simulator_lag_ms       p50={s['p50']:.3f} p99={s['p99']:.3f} max={s['max']:.3f} (target p99 < 50)")
PY

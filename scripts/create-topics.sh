#!/usr/bin/env bash
# Creates the Kafka topics used by odds-sim. Idempotent: existing topics are kept.
# Every topic is keyed by match_id, so all messages of a match land on one partition
# and keep their order.
set -euo pipefail

COMPOSE="${COMPOSE:-docker compose}"
PARTITIONS="${TOPIC_PARTITIONS:-6}"
REPLICAS="${TOPIC_REPLICAS:-1}"
RETENTION_MS="${TOPIC_RETENTION_MS:-604800000}" # 7 days

TOPICS=(
  match.events
  prices.updates
  markets.control
  bets.placed
  bets.decisions
)

existing="$($COMPOSE exec -T redpanda rpk topic list --format json | python3 -c \
  'import json,sys; print("\n".join(t["name"] for t in json.load(sys.stdin)))')"

for topic in "${TOPICS[@]}"; do
  if grep -qx "$topic" <<<"$existing"; then
    echo "topic $topic: exists"
    continue
  fi
  $COMPOSE exec -T redpanda rpk topic create "$topic" \
    --partitions "$PARTITIONS" \
    --replicas "$REPLICAS" \
    --topic-config "retention.ms=$RETENTION_MS" \
    --topic-config "cleanup.policy=delete" >/dev/null
  echo "topic $topic: created ($PARTITIONS partitions)"
done

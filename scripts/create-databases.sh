#!/usr/bin/env bash
# Creates the extra Postgres databases the stack needs. Idempotent.
set -euo pipefail

COMPOSE="${COMPOSE:-docker compose}"
DATABASES=(mlflow)

for db in "${DATABASES[@]}"; do
  if $COMPOSE exec -T postgres sh -c "psql -U \"\$POSTGRES_USER\" -d \"\$POSTGRES_DB\" -tAc \"SELECT 1 FROM pg_database WHERE datname='$db'\"" | grep -q 1; then
    echo "database $db: exists"
  else
    $COMPOSE exec -T postgres sh -c "createdb -U \"\$POSTGRES_USER\" $db"
    echo "database $db: created"
  fi
done

#!/usr/bin/env bash
# Renders envoy.yaml.tmpl with the GATEWAY_* variables and starts Envoy.
# The Envoy image has no envsubst; a missing variable is an error, never an empty value.
set -euo pipefail

template="${1:-/etc/envoy/envoy.yaml.tmpl}"
output="${2:-/tmp/envoy.yaml}"
rendered="$(cat "$template")"

for name in $(grep -o '\${GATEWAY_[A-Z_]*}' "$template" | sort -u | tr -d '${}'); do
  if [[ -z "${!name:-}" ]]; then
    echo "render.sh: $name is not set" >&2
    exit 1
  fi
  rendered="${rendered//\$\{$name\}/${!name}}"
done
printf '%s\n' "$rendered" >"$output"

if [[ "${GATEWAY_RENDER_ONLY:-}" == "1" ]]; then
  exit 0
fi
exec /docker-entrypoint.sh envoy -c "$output" --concurrency "${GATEWAY_CONCURRENCY:-2}" \
  --log-level "${GATEWAY_LOG:-warn}"

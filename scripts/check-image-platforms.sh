#!/usr/bin/env bash
# Fails if any image used by docker-compose.yml lacks linux/amd64 or linux/arm64.
set -euo pipefail

COMPOSE="${COMPOSE:-docker compose}"
REQUIRED=(amd64 arm64)
status=0

while read -r image; do
  archs="$(docker manifest inspect "$image" | python3 -c '
import json, sys
manifest = json.load(sys.stdin)
print(" ".join(sorted({m["platform"]["architecture"] for m in manifest.get("manifests", [])
                       if m.get("platform", {}).get("os") == "linux"})))')"
  missing=()
  for arch in "${REQUIRED[@]}"; do
    [[ " $archs " == *" $arch "* ]] || missing+=("$arch")
  done
  if ((${#missing[@]})); then
    printf "%-50s MISSING %s\n" "$image" "${missing[*]}"
    status=1
  else
    printf "%-50s ok (%s)\n" "$image" "$archs"
  fi
done < <($COMPOSE --profile obs --profile tools config --images | sort -u)

exit "$status"

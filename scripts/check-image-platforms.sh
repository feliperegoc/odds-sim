#!/usr/bin/env bash
# Fails if any image used by docker-compose.yml lacks linux/amd64 or linux/arm64.
set -euo pipefail

COMPOSE="${COMPOSE:-docker compose}"
REQUIRED=(amd64 arm64)
status=0

while read -r image; do
  if [[ "$image" == odds-sim/* ]]; then
    # Built from a Dockerfile in this repo; the CI "images" job builds it for both platforms.
    printf "%-50s built here (CI builds linux/amd64 + linux/arm64)\n" "$image"
    continue
  fi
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
done < <($COMPOSE --profile obs --profile tools --profile quant --profile engine --profile api --profile sim --profile load config --images | sort -u)

exit "$status"

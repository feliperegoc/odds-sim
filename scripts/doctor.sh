#!/usr/bin/env bash
# Checks every tool the project needs and prints versions and machine specs.
# Exit code is non-zero if any required tool is missing or below the minimum version.
set -uo pipefail

export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"

# Usable memory reported by the Docker VM (an 8 GiB allocation reports ~7.75 GiB).
DOCKER_MIN_MEM_GB="${DOCKER_MIN_MEM_GB:-7}"

RED=$'\033[31m'; GREEN=$'\033[32m'; YELLOW=$'\033[33m'; RESET=$'\033[0m'
failures=0
warnings=0

# version_ge A B -> true if A >= B (dotted numeric versions)
version_ge() {
  [ "$(printf '%s\n%s\n' "$2" "$1" | sort -V | head -n1)" = "$2" ]
}

# check <label> <min_version> <command that prints a line containing the version>
check() {
  local label="$1" min="$2"; shift 2
  local out version
  if ! out="$("$@" 2>&1 | head -n1)" || [ -z "$out" ]; then
    printf "  %-16s %sMISSING%s (min %s)\n" "$label" "$RED" "$RESET" "$min"
    failures=$((failures + 1))
    return
  fi
  version="$(printf '%s' "$out" | grep -Eo '[0-9]+\.[0-9]+(\.[0-9]+)?' | head -n1)"
  if [ -z "$version" ]; then
    printf "  %-16s %s?%s       could not parse: %s\n" "$label" "$YELLOW" "$RESET" "$out"
    warnings=$((warnings + 1))
  elif version_ge "$version" "$min"; then
    printf "  %-16s %sOK%s      %-10s (min %s)\n" "$label" "$GREEN" "$RESET" "$version" "$min"
  else
    printf "  %-16s %sTOO OLD%s %-10s (min %s)\n" "$label" "$RED" "$RESET" "$version" "$min"
    failures=$((failures + 1))
  fi
}

echo "== Machine"
os="$(uname -s)"
arch="$(uname -m)"
if [ "$os" = "Darwin" ]; then
  cpu="$(sysctl -n machdep.cpu.brand_string)"
  cores="$(sysctl -n hw.ncpu)"
  ram_gb=$(( $(sysctl -n hw.memsize) / 1024 / 1024 / 1024 ))
  os_version="macOS $(sw_vers -productVersion)"
else
  cpu="$(grep -m1 'model name' /proc/cpuinfo 2>/dev/null | cut -d: -f2 | xargs || echo unknown)"
  cores="$(nproc)"
  ram_gb=$(( $(grep MemTotal /proc/meminfo | awk '{print $2}') / 1024 / 1024 ))
  os_version="$(. /etc/os-release 2>/dev/null && echo "$PRETTY_NAME" || uname -sr)"
fi
printf "  %-16s %s\n" "OS" "$os_version" "Arch" "$arch" "CPU" "$cpu" "Cores" "$cores" "RAM" "${ram_gb} GB"

echo "== Tools"
check "docker"         "24.0"   docker --version
check "docker compose" "2.20"   docker compose version
check "rustc"          "1.80"   rustc --version
check "cargo"          "1.80"   cargo --version
check "clippy"         "0.1"    cargo clippy --version
check "rustfmt"        "1.0"    rustfmt --version
check "python3.12"     "3.12"   uv run --no-project --python 3.12 python --version
check "uv"             "0.4"    uv --version
check "node"           "20.0"   node --version
check "pnpm"           "9.0"    pnpm --version
check "k6"             "0.50"   k6 version
check "buf"            "1.30"   buf --version
check "protoc"         "29.0"   protoc --version
check "terraform"      "1.6"    terraform version
check "pre-commit"     "3.0"    pre-commit --version
check "git"            "2.30"   git --version

if [ "$os" = "Darwin" ]; then
  if [ -f "$(brew --prefix 2>/dev/null)/opt/libomp/lib/libomp.dylib" ]; then
    printf "  %-16s %sOK%s      (OpenMP for LightGBM)\n" "libomp" "$GREEN" "$RESET"
  else
    printf "  %-16s %sMISSING%s (brew install libomp; needed by LightGBM)\n" "libomp" "$RED" "$RESET"
    failures=$((failures + 1))
  fi
fi

echo "== Docker daemon"
if docker_info="$(docker info --format '{{.NCPU}} {{.MemTotal}}' 2>/dev/null)"; then
  docker_cpus="${docker_info% *}"
  docker_mem_gb=$(( ${docker_info#* } / 1024 / 1024 / 1024 ))
  printf "  %-16s %sRUNNING%s %s CPUs, %s GB\n" "daemon" "$GREEN" "$RESET" "$docker_cpus" "$docker_mem_gb"
  if [ "$docker_mem_gb" -lt "$DOCKER_MIN_MEM_GB" ]; then
    printf "  %sWARN%s Docker has %s GB; the core stack needs >= %s GB (Settings > Resources).\n" \
      "$YELLOW" "$RESET" "$docker_mem_gb" "$DOCKER_MIN_MEM_GB"
    warnings=$((warnings + 1))
  fi
else
  printf "  %-16s %sNOT RUNNING%s\n" "daemon" "$RED" "$RESET"
  failures=$((failures + 1))
fi

echo
if [ "$failures" -gt 0 ]; then
  echo "${RED}doctor: ${failures} problem(s), ${warnings} warning(s)${RESET}"
  exit 1
fi
echo "${GREEN}doctor: all tools OK${RESET} (${warnings} warning(s))"

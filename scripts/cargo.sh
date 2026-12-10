#!/usr/bin/env bash
# Runs cargo with rustup on PATH (Homebrew installs rustup keg-only).
set -euo pipefail
export PATH="${RUSTUP_BIN:-/opt/homebrew/opt/rustup/bin}:${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
exec cargo "$@"

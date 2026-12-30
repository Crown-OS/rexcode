#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
unset REXCODE_APP REXCODE_ORIGIN REXCODE_MANAGED_ENGINE REXCODE_DATA_DIR REXCODE_IPC_PORT \
  REXCODE_EDGE_URL REXCODE_WORKOS_CLIENT_ID REXCODE_CALLBACK_PORT REXCODE_IPC_TOKEN REXCODE_IPC_TOKEN_FILE

(cd "$ROOT" && LUAU_CXXFLAGS=-DNDEBUG cargo build --release -p rexcode --bin rexcode-engine)
cd "$ROOT/apps/zgx"
REXCODE_ZGX_ENGINE_BIN="$ROOT/target/release/rexcode-engine" exec cargo run --release -- "${@:-main}"

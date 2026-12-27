#!/usr/bin/env bash
set -euo pipefail
export CROWN_CONFIG_DIR="${CROWN_CONFIG_DIR:-/tmp/crownos-test}"
cd "$(dirname "$0")/../crates/rexcode-ui"
cargo fmt --all -- --check
cargo build --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked

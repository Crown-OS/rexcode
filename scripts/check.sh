#!/usr/bin/env bash
set -euo pipefail
export CROWN_CONFIG_DIR="${CROWN_CONFIG_DIR:-/tmp/crownos-test}"
cargo fmt --all -- --check
cargo build --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked

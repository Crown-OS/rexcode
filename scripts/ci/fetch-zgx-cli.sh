#!/usr/bin/env bash
# The zgx CLI at the revision apps/zgx/Cargo.toml pins, built into ~/zgx-cli
# unless CI restored it there from its cache.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
rev="$(sed -n 's/^zgx = .*rev = "\([0-9a-f]*\)".*/\1/p' "$root/apps/zgx/Cargo.toml")"
test -n "$rev" || { echo "could not read zgx's rev from apps/zgx/Cargo.toml" >&2; exit 1; }

dest="${ZGX_CLI_ROOT:-$HOME/zgx-cli}"
if [ -x "$dest/bin/zgx" ] && [ "$(cat "$dest/rev" 2>/dev/null)" = "$rev" ]; then
  echo "zgx CLI $rev is already here"
  exit 0
fi

CARGO_TARGET_DIR="${RUNNER_TEMP:-/tmp}/zgx-cli-target" cargo install --locked --force \
  --git https://github.com/zeronsh/zgx --rev "$rev" \
  zgx-script --bin zgx --features inspect --root "$dest"
echo "$rev" > "$dest/rev"

#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
while read -r rev repo; do
  [[ "$rev" =~ ^[0-9a-f]{40}$ && "$repo" =~ ^crown[a-z-]+$ ]]
  dest="../$repo"
  if [[ ! -e "$dest" ]]; then
    git init -q "$dest"
    git -C "$dest" fetch --depth 1 "https://github.com/Crown-OS/$repo.git" "$rev"
    git -C "$dest" checkout --detach "$rev"
  fi
  test "$(git -C "$dest" rev-parse HEAD)" = "$rev" || { echo "$dest is not at $rev" >&2; exit 1; }
done < crownui.lock

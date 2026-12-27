#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1-}" in ""|--desktop) ;; *) echo "usage: toolkit.sh [--desktop]" >&2; exit 2 ;; esac
while read -r rev repo; do
  [[ "$rev" =~ ^[0-9a-f]{40}$ && "$repo" =~ ^crown[a-z-]+$ ]]
  if [[ ${1-} == --desktop && "$repo" == crownui ]]; then
    rev=b588239e6d70b8d8d0c3050e1934a96f4a6f41ab
  fi
  dest="../$repo"
  if [[ ! -e "$dest" ]]; then
    git init -q "$dest"
    git -C "$dest" fetch --depth 1 "https://github.com/Crown-OS/$repo.git" "$rev"
    git -C "$dest" checkout --detach "$rev"
  fi
  test "$(git -C "$dest" rev-parse HEAD)" = "$rev" || { echo "$dest is not at $rev" >&2; exit 1; }
done < crownui.lock

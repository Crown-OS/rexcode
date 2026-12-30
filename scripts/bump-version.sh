#!/usr/bin/env bash
# Sets the version the next release has, in Cargo.toml and both lockfiles.
#
#   scripts/bump-version.sh 0.4.0
set -euo pipefail
cd "$(dirname "$0")/.."
version="${1:-}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "usage: $0 <major.minor.patch>" >&2; exit 2; }

current="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [ "$current" = "$version" ] || [ "$(printf '%s\n' "$current" "$version" | sort -V | tail -1)" != "$version" ]; then
  echo "$version isn't newer than $current: installed apps wouldn't take it" >&2
  exit 1
fi

sed -i.bak "s/^version = \"$current\"\$/version = \"$version\"/" Cargo.toml
rm Cargo.toml.bak
cargo update --quiet --workspace
cargo update --quiet --workspace --manifest-path apps/zgx/Cargo.toml

cat <<NEXT
$current → $version. To release it:

  git commit -am "Release $version"
  git push origin main
  git tag v$version
  git push origin v$version
NEXT

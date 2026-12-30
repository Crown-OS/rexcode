#!/usr/bin/env bash
# Completes a folder of release packages: checks every platform's is there, then
# adds what installed apps and the Linux installer read beside them.
#
#   scripts/ci/release-files.sh <version> <folder>
#
#   manifest.json   the version and each package's sha256 (crates/update)
#   latest.txt      the version alone (install.sh)
#   install.sh      the Linux installer
#   SHA256SUMS      for people
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
version="$1"
cd "$2"

missing=0
for platform in linux-x86_64.tar.gz linux-aarch64.tar.gz \
    macos-arm64.dmg macos-arm64-app.tar.gz \
    windows-x86_64.zip windows-x86_64.exe windows-x86_64-setup.exe; do
  if [ ! -s "rexcode-$version-$platform" ]; then
    echo "::error::no rexcode-$version-$platform" >&2
    missing=1
  fi
done
[ "$missing" -eq 0 ] || { ls -l >&2; exit 1; }

packages=("rexcode-$version-"*)
sha256sum "${packages[@]}" > SHA256SUMS
jq -Rn --arg version "$version" '
  {version: $version, minimumMacOS: "13.0",
   files: [inputs | capture("^(?<sha256>[0-9a-f]{64})  (?<name>.+)$") | {key: .name, value: {sha256}}] | from_entries}
' < SHA256SUMS > manifest.json
printf '%s' "$version" > latest.txt
cp "$root/edge/src/install.sh" install.sh
sha256sum install.sh >> SHA256SUMS
cat manifest.json

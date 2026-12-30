#!/usr/bin/env bash
# actionlint over .github/workflows, and shellcheck over their scripts where it's installed.
set -euo pipefail
cd "$(dirname "$0")/../.."
version=1.7.12
sha256=8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
curl --proto '=https' --tlsv1.2 -fsSL --retry 5 -o "$tmp/actionlint.tar.gz" \
  "https://github.com/rhysd/actionlint/releases/download/v$version/actionlint_${version}_linux_amd64.tar.gz"
echo "$sha256  $tmp/actionlint.tar.gz" | sha256sum -c -
tar -xzf "$tmp/actionlint.tar.gz" -C "$tmp" actionlint
# Problems only: style suggestions differ between shellcheck versions.
SHELLCHECK_OPTS=--severity=warning "$tmp/actionlint" -color

#!/usr/bin/env bash
# cargo-nextest, prebuilt, for any runner CI uses.
set -euo pipefail
version=0.9.146

case "$(uname -s):$(uname -m)" in
  Linux:x86_64) target=x86_64-unknown-linux-gnu sha256=682c21b777c333e96fd532e114d3a5a894e0729ab88d94c0a9f20f8419695428 ;;
  Linux:aarch64) target=aarch64-unknown-linux-gnu sha256=b2e33d7c72de7ade0ff7b3a948ac37516b24f8a836b7a8870c1f634a94be9de9 ;;
  Darwin:*) target=universal-apple-darwin sha256=39785160b3c2f6ed9a765049cf4fa79f3b39aa02eb7598a5a0e2a1a0b9ffb9a8 ;;
  MINGW*:x86_64 | MSYS*:x86_64) target=x86_64-pc-windows-msvc sha256=809b01f2c94d031ab6cf5f4d4a4f477c8f51b69c96ab3cb2fe4db7ecb222d0d3 ;;
  *) echo "install-nextest.sh: no build for $(uname -s) $(uname -m)" >&2; exit 1 ;;
esac

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
curl --proto '=https' --tlsv1.2 -fsSL --retry 5 -o nextest.tar.gz \
  "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-$version/cargo-nextest-$version-$target.tar.gz"
if command -v sha256sum >/dev/null 2>&1; then
  echo "$sha256  nextest.tar.gz" | sha256sum -c -
else
  echo "$sha256  nextest.tar.gz" | shasum -a 256 -c -
fi
mkdir -p "$HOME/.cargo/bin"
tar -xzf nextest.tar.gz -C "$HOME/.cargo/bin"
"$HOME/.cargo/bin/cargo-nextest" nextest --version

#!/usr/bin/env bash
# Run after the native checks, so the SDK notice matches the tested build.
set -euo pipefail
cd "$(dirname "$0")/.."
kind=${1:?expected desktop or headless}
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
args=("$kind" --out target/dist)
if [[ ${GITHUB_REF_TYPE:-} == tag ]]; then
    args+=(--release-tag "$GITHUB_REF_NAME")
fi
if [[ $kind == desktop ]]; then
    engine=5d33e22e192980309c55b1b25bde7f984284dca9
    url="https://storage.googleapis.com/flutter_infra_release/flutter/$engine/sky_engine.zip"
    notices="$scratch/impeller"
    mkdir "$notices"
    cp crates/rexcode-ui/target/.impeller_cache/linux_x64/LICENSE.sdk.md "$notices/"
    grep -Fq "$url" "$notices/LICENSE.sdk.md"
    curl --fail --silent --show-error --retry 3 "$url" -o "$scratch/engine.zip"
    echo "d2fff24be294da091fe6edcd1449ed6a9c5c8c7620778c18355972da360b773e  $scratch/engine.zip" | sha256sum -c -
    unzip -p "$scratch/engine.zip" sky_engine/LICENSE > "$notices/LICENSE.flutter"
    args+=(--notices "$notices")
fi
archive=$(python3 -B packaging/package.py "${args[@]}")
python3 -B packaging/smoke.py "$archive"

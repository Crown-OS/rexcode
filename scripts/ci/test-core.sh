#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."

skip=" codex_availability windows_native managed_install muse_account_live pi_live omp_live real_acp_lifecycle real_quiet_survey coordinator "
tests=()
for f in crates/harness/tests/*.rs crates/preview/tests/*.rs crates/doc/tests/*.rs; do
  name="$(basename "$f" .rs)"
  [[ "$skip" == *" $name "* ]] || tests+=(--test "$name")
done
for t in misc geometry session_publication restart_resume side_chats message_queue voice_runtime device_routing device_room plugin_services restart_hook; do
  tests+=(--test "$t")
done

exec cargo nextest run --config-file scripts/ci/nextest.toml --locked --no-fail-fast \
  -p rexcode-harness -p rexcode-engine -p rexcode-sync -p rexcode-update -p rexcode-doc -p rexcode-preview \
  -p rexcode-mcp -p rexcode-proto -p rexcode-rpc -p rexcode-orb -p rexcode-voice-session -p rexcode-voice-media \
  -p rexcode-cli -p rexcode-launch -p rexcode-notify -p rexcode-voice \
  --features rexcode-harness/native-fixture \
  --lib --bins "${tests[@]}" \
  -E 'not ((package(rexcode-proto) & not test(voice)) | (package(rexcode-rpc) & kind(lib)))' "$@"

#!/usr/bin/env bash
# Which parts of CI a change needs, as `name=true|false` lines. Everything runs
# except on a pull request, whose merge commit is compared with its base.
# Paths a part can't read are listed; anything not listed runs it.
#
#   scripts/ci/changes.sh <event name>
set -euo pipefail
cd "$(dirname "$0")/../.."

if [ "${1:-}" != pull_request ]; then
  printf '%s=true\n' core desktop mobile edge
  exit 0
fi

files="$(git diff --name-only HEAD^1 HEAD)"
prose='docs/.*\.md|[^/]*\.md|apps/[^/]*/README\.md|LICENSE|\.github/dependabot\.yml'
web='apps/(admin-web|card-web|www-redirect)/.*'

unless() {
  if grep -qvxE "$2" <<<"$files"; then echo "$1=true"; else echo "$1=false"; fi
}
when() {
  if grep -qxE "$2" <<<"$files"; then echo "$1=true"; else echo "$1=false"; fi
}

unless core "$prose|$web|apps/(ios|android|zgx)/.*"
unless desktop "$prose|$web|apps/(ios|android)/.*|edge/.*"
unless mobile "$prose|$web|apps/(zgx|rexcode)/.*|edge/.*|dist/.*"
when edge 'edge/.*|apps/card-web/.*|\.github/workflows/ci\.yml|scripts/ci/changes\.sh'

#!/usr/bin/env bash
# Web unit tests and package type-checks on a throwaway runner that has Bun
# but no Node. Vitest must run under Node, as CI and `apps/web`'s own `test`
# script do: under Bun, `new Response('text')` has no content-type and a few
# suites fail for that reason alone.
#
#   bash tooling/amalgament/web-tests.sh tests          # whole vitest suite
#   bash tooling/amalgament/web-tests.sh tests 1/3      # one vitest shard
#   bash tooling/amalgament/web-tests.sh types          # packages/** type-checks
#
# Settings (all optional):
#   WEB_TESTS_TGZ     a source tarball to unpack on local disk and install
#                     there first. A network volume makes vitest crawl.
#   WEB_TESTS_LOG     where the full vitest output goes (default: web-tests.log
#                     in the directory the tests ran in).
#   WEB_TESTS_BUDGET  seconds vitest may take (default 4200).
#   WEB_TESTS_FILES   test files to run instead of the whole suite.
#
# Prints a summary: the `Test Files` and `Tests` lines exactly as vitest
# printed them, then every failing file. Never commit its logs.
set -u
MODE="${1:-tests}"
SHARD="${2:-}"
cd "$(dirname "$0")/../.."

# Node 22 LTS, linux-x64, from nodejs.org, checked against its published sum.
install_node() {
  if /opt/node/bin/node --version >/dev/null 2>&1; then return 0; fi
  local base="https://nodejs.org/dist/latest-v22.x" sums name
  sums="$(curl -fsSL "$base/SHASUMS256.txt")" || return 1
  name="$(printf '%s\n' "$sums" | awk '/linux-x64\.tar\.gz$/ {print $2}')"
  [ -n "$name" ] || return 1
  curl -fsSL "$base/$name" -o "/tmp/$name" || return 1
  (cd /tmp && printf '%s\n' "$sums" | grep " $name\$" | sha256sum -c -) || return 1
  mkdir -p /opt/node && tar -xzf "/tmp/$name" -C /opt/node --strip-components=1
}

if [ -n "${WEB_TESTS_TGZ:-}" ]; then
  rm -rf /tmp/web-tests && mkdir -p /tmp/web-tests
  tar -xzf "$WEB_TESTS_TGZ" -C /tmp/web-tests || exit 2
  cd /tmp/web-tests
  bun install >/tmp/web-tests-install.log 2>&1 || { tail -20 /tmp/web-tests-install.log; exit 2; }
  (cd packages/sdk && bun install >>/tmp/web-tests-install.log 2>&1)
fi
ROOT="$PWD"

install_node || { echo "could not install Node"; exit 2; }
export PATH="/opt/node/bin:$PATH"
echo "node $(node --version), in $ROOT"

if [ "$MODE" = "types" ]; then
  # CI builds the SDK before its type-checks (web-app-check-main.yml).
  (cd packages/sdk && bun run build) >/tmp/sdk-build.log 2>&1
  echo "packages/sdk build exit=$?"
  for dir in packages/*/; do
    script="$(cd "$dir" && node -e '
      const s = require("./package.json").scripts || {};
      process.stdout.write(s["type-check"] ? "type-check" : s.typecheck ? "typecheck" : s.check ? "check" : "");
    ' 2>/dev/null)"
    [ -n "$script" ] || { echo "${dir%/}: no type-check script"; continue; }
    log="/tmp/types-$(basename "$dir").log"
    (cd "$dir" && timeout 900 bun run "$script") >"$log" 2>&1
    echo "${dir%/}: $script exit=$? errors=$(grep -c 'error TS' "$log")"
    grep 'error TS' "$log" | cut -c1-300 | head -40
    # A failure with no TypeScript error is something else: show its end.
    if ! grep -q 'error TS' "$log"; then tail -5 "$log" | cut -c1-300; fi
  done
  exit 0
fi

cd apps/web
LOG="${WEB_TESTS_LOG:-$PWD/web-tests.log}"
START=$(date +%s)
# The same command as `bun run test`, under Node.
# shellcheck disable=SC2086
CI=1 NO_COLOR=1 timeout "${WEB_TESTS_BUDGET:-4200}" \
  node ../../node_modules/vitest/vitest.mjs run --fsModuleCache \
  ${SHARD:+--shard=$SHARD} ${WEB_TESTS_FILES:-} >"$LOG" 2>&1
CODE=$?
echo "vitest exit=$CODE shard=${SHARD:-none} minutes=$(( ($(date +%s) - START) / 60 ))"
[ "$CODE" = 124 ] && echo "vitest was stopped at its time budget: the counts below are partial"
grep -E '^ +(Test Files|Tests|Errors) ' "$LOG" | tail -4
echo "finished files: $(grep -cE '^ (✓|❯) ' "$LOG")"
echo "failing files:"
grep -E '^ ❯ .*\((0 test|[0-9]+ tests?.*)\)' "$LOG" | cut -c1-200
echo "failed suites and tests:"
grep -E '^ FAIL ' "$LOG" | sort -u | cut -c1-260

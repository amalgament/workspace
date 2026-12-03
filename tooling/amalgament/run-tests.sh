#!/usr/bin/env bash
# Run the whole Rust test suite once, the way CI's test job does
# (.github/workflows/code_check_cloud_storage.yml, job `test`), and keep going
# past failures. Meant for a throwaway runner with Postgres (all migrations
# applied to $DATABASE_URL) and Redis on localhost. No Kafka, docker or nix.
#
#   bash tooling/amalgament/run-tests.sh                  # whole workspace
#   bash tooling/amalgament/run-tests.sh -p teams -p crm  # only these packages
#   RUN_TESTS_EXCLUDE="a b" bash tooling/amalgament/run-tests.sh
#   RUN_TESTS_BUILD_ONLY=1 bash tooling/amalgament/run-tests.sh   # build, run nothing
#
# The build is the long part (every test binary of the workspace) and can be
# resumed: a build-only run that stops at its time limit keeps what it built,
# and the next run carries on from there.
#
# Build once, run in parts (see tooling/amalgament/combine-test-runs.sh):
#   RUN_TESTS_ARCHIVE=/cache/archives/<name>.tar.zst RUN_TESTS_PARTS=3 \
#     bash tooling/amalgament/run-tests.sh
#       builds every test binary, writes them as one nextest archive, runs
#       nothing, and prints how many tests each of the three parts holds
#       beside the whole list.
#   RUN_TESTS_FROM_ARCHIVE=/cache/archives/<name>.tar.zst RUN_TESTS_PARTITION=2/3 \
#     bash tooling/amalgament/run-tests.sh
#       runs part two of three from that archive, building nothing. Each part
#       runs on its own runner with its own Postgres and the same source tree.
#       nextest splits the list itself, so no test is dropped or run twice.
# Doctests are not run in any mode: nextest does not run them, and neither
# does CI's test job.
#
# Writes, in the repository root (never commit them):
#   test-all.log     full build and test output
#   test-junit.xml   one entry per test, with the output of each failure
# and prints at the end: passed, failed, ignored; each failed test as
# `crate::path::test_name`; and the test binaries that never ran.
#
# What it copies from CI: nextest, `--workspace --exclude sync_service --tests
# --all-features --no-tests=pass`, REDIS_URI, no debug info, lld, SQLX_OFFLINE
# unset, and template1 migrated so each `#[sqlx::test]` database starts with
# the schema (`just setup_test_template`). What it leaves out: `-Dwarnings`
# (warnings are not this script's question) and the Deno tests, which CI runs
# in a second pass with a pinned runtime.
set -u
cd "$(dirname "$0")/../.."
ROOT="$PWD"
LOG="$ROOT/test-all.log"
JUNIT="$ROOT/test-junit.xml"
START=$(date +%s)
# Seconds this script may take in all. The runner kills a run at 90 minutes.
BUDGET="${RUN_TESTS_BUDGET:-4800}"
: "${DATABASE_URL:?DATABASE_URL is required}"
unset SQLX_OFFLINE
export REDIS_URI="${REDIS_URI:-redis://127.0.0.1:6379}"
export RUST_BACKTRACE=1
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export RUSTFLAGS="${RUSTFLAGS:--C link-arg=-fuse-ld=lld}"
THREADS="${NEXTEST_TEST_THREADS:-32}"
# Test binaries are compiled and linked fewer at a time than libraries:
# linking thirty-two large binaries at once can exceed the runner's memory.
LINK_JOBS="${RUN_TESTS_LINK_JOBS:-12}"
: > "$LOG"
rm -f "$JUNIT"
say() { echo "$@" | tee -a "$LOG"; }

# One line a minute: time, memory in use and crates compiled, so a run that is
# killed still shows how far it got and whether memory was the reason.
PROGRESS="$ROOT/test-progress.log"
: > "$PROGRESS"
(
  while sleep 60; do
    used="$(cat /sys/fs/cgroup/memory.current 2>/dev/null \
      || cat /sys/fs/cgroup/memory/memory.usage_in_bytes 2>/dev/null \
      || awk '/^MemTotal/ {total=$2} /^MemAvailable/ {free=$2} END {print (total-free)*1024}' /proc/meminfo)"
    echo "$(date -u +%H:%M:%S) mem_gib=$(( used / 1073741824 )) compiled=$(grep -ac Compiling "$LOG") lines=$(wc -l < "$LOG")" | tee -a "$PROGRESS"
  done
) &
SAMPLER=$!
trap 'kill $SAMPLER 2>/dev/null' EXIT

# Postgres as CI configures it for concurrent tests, when this is the
# runner's own throwaway server (data directory /tmp/pg).
if [ -d /tmp/pg ] && command -v psql >/dev/null; then
  for setting in "synchronous_commit = off" "full_page_writes = off" "max_locks_per_transaction = 8192"; do
    psql "$DATABASE_URL" -qc "ALTER SYSTEM SET $setting" >>"$LOG" 2>&1
  done
  su postgres -c "$(command -v pg_ctl) -D /tmp/pg -w restart" >>"$LOG" 2>&1
  say "postgres max_locks_per_transaction: $(psql "$DATABASE_URL" -Atc 'SHOW max_locks_per_transaction' 2>&1)"
fi
TEMPLATE_URL="${DATABASE_URL%/*}/template1"
if sqlx migrate run --source crates/macro_db_client/migrations --database-url "$TEMPLATE_URL" >>"$LOG" 2>&1; then
  say "template1 migrated"
else
  say "template1 migration failed: each sqlx test applies the migrations itself (slow)"
fi

# nextest: a prebuilt binary first (seconds), then a source build.
if ! cargo nextest --version >/dev/null 2>&1; then
  mkdir -p "${CARGO_HOME:-$HOME/.cargo}/bin"
  curl -LsSf https://get.nexte.st/latest/linux | tar zxf - -C "${CARGO_HOME:-$HOME/.cargo}/bin" >>"$LOG" 2>&1
  cargo nextest --version >/dev/null 2>&1 || cargo install cargo-nextest --locked >>"$LOG" 2>&1
fi
if ! cargo nextest --version >/dev/null 2>&1; then
  say "nextest is not available; nothing was run"
  exit 2
fi
say "$(cargo nextest --version | head -1)"

# A test that hangs (waiting on a service the runner lacks) is killed after
# three minutes and reported as a failure, so one cannot hold the whole run.
# RUN_TESTS_KILL_AFTER_MINUTES gives a slow test longer, to tell slow from hung.
CONFIG="$(mktemp)"
# The report's path is absolute: the first whole run found none at the
# default place under the target directory.
# Three crates fail when too many of their tests run at once on this runner
# (database pool timeouts, a hang, a two second deadline around shell calls),
# so each is held to a few at a time. They are in the configuration, not on
# the command line, so they hold in every part of a split run. One email test
# takes over two minutes alone on this runner and gets longer before it is
# killed.
cat > "$CONFIG" <<TOML
[profile.default]
slow-timeout = { period = "60s", terminate-after = ${RUN_TESTS_KILL_AFTER_MINUTES:-3} }
[profile.default.junit]
path = "$JUNIT"
store-success-output = false
store-failure-output = true

[test-groups]
agent-harness = { max-threads = 2 }
import = { max-threads = 8 }
coding-agent-worker = { max-threads = 8 }

[[profile.default.overrides]]
filter = 'package(agent_harness)'
test-group = 'agent-harness'

[[profile.default.overrides]]
filter = 'package(import)'
test-group = 'import'

[[profile.default.overrides]]
filter = 'package(coding_agent_worker)'
test-group = 'coding-agent-worker'

[[profile.default.overrides]]
filter = 'package(email) & test(owned_address_read::other_inboxes_contacts_list_as_in_general)'
slow-timeout = { period = "60s", terminate-after = 10 }

# One test, by its full name, may be tried three times; every other test
# keeps no retries. It fails now and then on this runner's network stack:
# the client's send of an oversized frame gets a connection reset where the
# test expects the close on its next read. It fails the same way at
# production's commit on this runner and passes in other runs. If all three
# tries fail, the run fails. A pass that needed more than one try is listed
# as FLAKY with its try count. The test and the sync code are not changed.
[[profile.default.overrides]]
filter = 'package(document_storage_service) & test(=api::sync::test::oversized_websocket_message_closes_only_that_session)'
retries = 2
TOML

if [ "$#" -gt 0 ]; then
  select=("$@")
else
  select=(--workspace --exclude sync_service)
fi
excluded=()
for package in ${RUN_TESTS_EXCLUDE:-}; do
  select+=(--exclude "$package")
  excluded+=("$package (excluded by the caller)")
done
# What is built, and how a run is configured. An archive is built with the
# first and run with the second, so both modes use the same features, profile
# and settings.
build_opts=(--config 'profile.dev.package."*".debug=false' --tests --all-features)
run_opts=(--no-tests=pass --config-file "$CONFIG")
common=("${build_opts[@]}" "${run_opts[@]}")
ARCHIVE_OUT="${RUN_TESTS_ARCHIVE:-}"
ARCHIVE_IN="${RUN_TESTS_FROM_ARCHIVE:-}"
PARTITION="${RUN_TESTS_PARTITION:-}"

# A workspace package and every workspace package that depends on it.
dependents() {
  cargo metadata --format-version 1 --all-features 2>/dev/null | python3 -c '
import json, sys
meta = json.load(sys.stdin)
members = set(meta["workspace_members"])
name = {p["id"]: p["name"] for p in meta["packages"]}
users = {}
for node in meta["resolve"]["nodes"]:
    for dep in node["dependencies"]:
        users.setdefault(dep, set()).add(node["id"])
todo = [i for i in members if name[i] == sys.argv[1]]
seen = set(todo)
while todo:
    for user in users.get(todo.pop(), ()):
        if user not in seen:
            seen.add(user)
            todo.append(user)
print(" ".join(sorted(name[i] for i in seen & members)))
' "$1"
}

# Build every test binary. One that does not compile stops cargo, so its
# package is left out and the build is tried again: the rest still run.
left() { echo $(( BUDGET - ($(date +%s) - START) )); }
# Libraries first, at full width: no linking, so memory stays low.
if [ "$#" -eq 0 ] && [ -z "$ARCHIVE_IN" ]; then
  say "== libraries: ${select[*]}"
  timeout --signal=INT --kill-after=60 "$(left)" \
    cargo build "${select[@]}" --lib --all-features --keep-going \
    --config 'profile.dev.package."*".debug=false' >>"$LOG" 2>&1
  say "== libraries exit: $? after $(( ($(date +%s) - START) / 60 )) minutes"
fi
built=no
for attempt in 1 2 3 4 5 6 7 8; do
  # Running from an archive builds nothing.
  [ -z "$ARCHIVE_IN" ] || break
  [ "$(left)" -gt 60 ] || { say "== out of time before the test binaries were built"; break; }
  say "== build attempt $attempt: ${select[*]}"
  BUILD_LOG="$(mktemp)"
  timeout --signal=INT --kill-after=60 "$(left)" \
    cargo nextest run "${select[@]}" "${common[@]}" --no-run --build-jobs "$LINK_JOBS" 2>&1 | tee "$BUILD_LOG" >>"$LOG"
  code=${PIPESTATUS[0]}
  if [ "$code" -eq 0 ]; then
    built=yes
    break
  fi
  # A failed build script is reported in its own words; it breaks the
  # package's library, so it is treated like one that does not compile.
  broken="$( (grep -oE 'could not compile `[^`]+` \([^)]*\)' "$BUILD_LOG"
    grep -oE 'failed to run custom build command for `[^ `]+' "$BUILD_LOG" \
      | sed -E 's/.*`([^ `]+)$/could not compile `\1` (build script)/') | sort -u)"
  grep -E '^error' "$BUILD_LOG" | sort | uniq -c | sort -rn | head -40
  [ -n "$broken" ] || break
  [ "$#" -eq 0 ] || break
  added=no
  while IFS= read -r line; do
    package="$(echo "$line" | sed -E 's/could not compile `([^`]+)`.*/\1/')"
    packages="$package"
    reason="$line"
    case "$line" in
      *test*) ;;
      # The library or binary itself is broken, so nothing that depends on
      # it can be built either.
      *) packages="$(dependents "$package")"; reason="$line, and what depends on it" ;;
    esac
    [ -n "$packages" ] || packages="$package"
    for package in $packages; do
      case " ${select[*]} " in
        *" --exclude $package "*) ;;
        *) select+=(--exclude "$package"); excluded+=("$package: $reason"); added=yes ;;
      esac
    done
  done <<< "$broken"
  [ "$added" = yes ] || break
done

if [ -n "${RUN_TESTS_BUILD_ONLY:-}" ]; then
  say "== build only: built=$built after $(( ($(date +%s) - START) / 60 )) minutes"
  echo "left out (${#excluded[@]}):"
  for line in "${excluded[@]:-}"; do
    [ -z "$line" ] || echo "$line"
  done
  [ "$built" = yes ] && exit 0
  exit 1
fi

# Counts the tests a `cargo nextest list --message-format json` names that
# would run (not ignored, and inside the part asked for).
runnable() {
  python3 -c '
import json, sys
suites = json.load(sys.stdin)["rust-suites"]
print(sum(
    1
    for suite in suites.values()
    for case in suite["testcases"].values()
    if not case["ignored"] and case["filter-match"]["status"] == "matches"
))'
}

if [ -n "$ARCHIVE_OUT" ]; then
  if [ "$built" != yes ]; then
    say "== the test binaries did not build; no archive was written"
    exit 1
  fi
  mkdir -p "$(dirname "$ARCHIVE_OUT")"
  say "== archive: $ARCHIVE_OUT"
  cargo nextest archive "${select[@]}" "${build_opts[@]}" --build-jobs "$LINK_JOBS" \
    --archive-file "$ARCHIVE_OUT" >>"$LOG" 2>&1
  code=$?
  say "== archive exit: $code, $(du -h "$ARCHIVE_OUT" 2>/dev/null | cut -f1), after $(( ($(date +%s) - START) / 60 )) minutes"
  [ "$code" -eq 0 ] || exit 1
  # The proof that a split run covers the whole list: the parts' counts are
  # printed beside the whole and must add up to it.
  whole="$(cargo nextest list "${select[@]}" "${build_opts[@]}" --config-file "$CONFIG" \
    --message-format json 2>>"$LOG" | runnable)"
  say "whole list: $whole tests would run"
  parts="${RUN_TESTS_PARTS:-3}"
  sum=0
  for part in $(seq 1 "$parts"); do
    count="$(cargo nextest list "${select[@]}" "${build_opts[@]}" --config-file "$CONFIG" \
      --partition "count:$part/$parts" --message-format json 2>>"$LOG" | runnable)"
    say "part $part/$parts: $count tests would run"
    sum=$(( sum + ${count:-0} ))
  done
  say "parts add up to: $sum (whole list: $whole)"
  echo "left out (${#excluded[@]}):"
  for line in "${excluded[@]:-}"; do
    [ -z "$line" ] || echo "$line"
  done
  [ "$sum" = "$whole" ] && exit 0
  exit 1
fi

if [ -n "$ARCHIVE_IN" ]; then
  # The archive holds the binaries; the source tree here stands in for the
  # one they were built from.
  from=(--archive-file "$ARCHIVE_IN" --workspace-remap "$ROOT")
  [ -z "$PARTITION" ] || from+=(--partition "count:$PARTITION")
  remaining="$(left)"
  [ "$remaining" -gt 120 ] || remaining=120
  say "== run from archive $ARCHIVE_IN${PARTITION:+, part $PARTITION}; $remaining seconds left for the tests"
  timeout --signal=INT --kill-after=60 "$remaining" \
    cargo nextest run "${from[@]}" "${run_opts[@]}" --no-fail-fast --test-threads "$THREADS" >>"$LOG" 2>&1
  say "== nextest exit: $?"
  [ -s "$JUNIT" ] || say "no junit report was written"
elif [ "$built" = yes ]; then
  remaining="$(left)"
  [ "$remaining" -gt 120 ] || remaining=120
  say "== run: build took $(( ($(date +%s) - START) / 60 )) minutes; $remaining seconds left for the tests"
  timeout --signal=INT --kill-after=60 "$remaining" \
    cargo nextest run "${select[@]}" "${common[@]}" --build-jobs "$LINK_JOBS" --no-fail-fast --test-threads "$THREADS" >>"$LOG" 2>&1
  say "== nextest exit: $?"
  if [ ! -s "$JUNIT" ]; then
    found="$(find "${CARGO_TARGET_DIR:-target}/nextest" -name '*.xml' -newer "$PROGRESS" 2>/dev/null | head -1)"
    if [ -n "$found" ]; then cp "$found" "$JUNIT"; else say "no junit report was written"; fi
  fi
else
  say "== the test binaries did not build; nothing was run"
fi

echo
echo "===== RESULT ====="
grep -aE '^\s*Summary \[' "$LOG" | tail -1
grep -aE '^\s*(Starting|Cancelling|error: test run failed)' "$LOG" | tail -3
python3 - "$JUNIT" "$LOG" <<'PY'
import re
import sys
import xml.etree.ElementTree as ET

junit, log = sys.argv[1], sys.argv[2]
text = open(log, errors="replace").read()
passed = failed = ignored = None
summary = re.findall(r"Summary \[[^\]]*\]\s*(.*)", text)
if summary:
    line = summary[-1]
    def count(word):
        found = re.search(r"(\d+) " + word, line)
        return int(found.group(1)) if found else 0
    passed, ignored = count("passed"), count("skipped")
    failed = count("failed") + count("timed out") + count("exec failed")
    print(f"tests run: {count('tests? run')}")
bad = []
try:
    for case in ET.parse(junit).getroot().iter("testcase"):
        if case.find("failure") is not None or case.find("error") is not None:
            bad.append(f"{case.get('classname')}::{case.get('name')}")
except (OSError, ET.ParseError) as error:
    print(f"junit report unreadable: {error}")
    for status, binary, name in re.findall(
        r"^\s*(FAIL|TIMEOUT|SIGNAL|ABORT|SIG[A-Z]+|LEAK-FAIL) \[[^\]]*\](?: \([^)]*\))? +(\S+) (\S+)$", text, re.M
    ):
        bad.append(f"{binary}::{name}")
bad = sorted(set(bad))
# A test that passed only after a retry: its last FLAKY line gives the try
# it passed on.
flaky = {}
for tries, binary, name in re.findall(
    r"^\s*FLAKY (\d+/\d+) \[[^\]]*\](?: \([^)]*\))? +(\S+) (\S+)$", text, re.M
):
    flaky[f"{binary}::{name}"] = tries
print(f"passed: {passed}")
print(f"failed: {failed if failed is not None else len(bad)}")
# In a split run this also counts the tests that belong to the other parts.
print(f"ignored: {ignored}")
print(f"failed tests ({len(bad)}):")
for name in bad:
    print(name)
print(f"flaky tests ({len(flaky)}):")
for name, tries in sorted(flaky.items()):
    print(f"{name} FLAKY passed on try {tries}")
PY
echo "test binaries not run (${#excluded[@]}):"
for line in "${excluded[@]:-}"; do
  [ -z "$line" ] || echo "$line"
done
exit 0

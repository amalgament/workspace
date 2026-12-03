#!/usr/bin/env bash
# Bring the output of tooling/amalgament/regenerate.sh back from the runner.
#
#   bash tooling/amalgament/regenerate-apply.sh <run folder>/changed.tgz [--force|--partial]
#
# The archive is unpacked into a temporary folder, never into the worktree.
# Only paths that are known generated outputs are copied in or deleted, using
# the exact change list the runner recorded. Everything else the run changed
# (for example a member Cargo.toml that `cargo x deps` edited, or a hand-written
# file that biome reformatted) is listed and left alone: its copy stays in the
# temporary folder for review. A member Cargo.toml in that list usually only
# gained the workspace-hack dependency line: copy it by hand after reading it.
# A generated file with uncommitted local changes is skipped unless --force.
# If any generator failed, nothing is applied unless --partial (or --force):
# a failed generator can leave its outputs deleted or half-written.
# Nothing is staged or committed: review `git status` and commit by path.

set -euo pipefail

ARCHIVE="${1:?usage: regenerate-apply.sh <changed.tgz> [--force]}"
FORCE="${2:-}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/regen-apply.XXXXXX")"
tar -xzf "$ARCHIVE" -C "$TMP"
CHANGES="$TMP/.regen-out/changes.txt"
[ -f "$CHANGES" ] || { echo "no .regen-out/changes.txt in the archive: was regenerate.sh run before collect?"; exit 1; }

if [ -z "$FORCE" ] && awk -F'\t' '$1 == "gen" && $3 != 0 { bad = 1 } END { exit !bad }' "$TMP/.regen-out/results.tsv"; then
  echo "a generator failed in this run; nothing applied. Results:"
  cat "$TMP/.regen-out/results.tsv"
  echo "pass --partial to apply anyway, then check each failed generator's files before committing"
  exit 1
fi

GENERATED='^(\.sqlx/query-[0-9a-f]+\.json
|apps/web/src/lib/service-clients/[^/]+/generated/.*
|apps/web/src/lib/service-clients/[^/]+/openapi\.json
|apps/web/src/lib/service-clients/service-storage/graphql/generated/.*
|apps/web/src/features/dynamic-ui/generated/.*
|apps/web/src/lib/core/database-sql/generated/.*
|apps/web/src/lib/graphql-cache/generated/.*
|apps/web/src/lib/graphql-cache/people/generated\.ts
|crates/client/cache-core/src/people/schema\.json
|packages/lexical-core/generated/.*
|packages/sdk/specs/.*
|packages/sdk/generated/.*
|packages/entity-icons/catalog\.generated\.ts
|crates/model-entity/src/appearance_icons\.generated\.rs
|services/coding-agent-worker/src/protocol/generated\.ts
|static_assets/schema\.graphql
|crates/workspace-hack/Cargo\.toml
|\.github/workspace-dep-closures\.json
|\.github/kafka-cluster-topics\.json
|\.github/workflows/[^/]+\.yml
|Cargo\.lock
|bun\.lock
|packages/sdk/bun\.lock)$'
GENERATED="$(printf '%s' "$GENERATED" | tr -d '\n')"

applied=0; deleted=0; skipped=0; other=0
while IFS=$'\t' read -r status path; do
  [ -n "$path" ] || continue
  if ! printf '%s\n' "$path" | grep -Eq "$GENERATED"; then
    echo "NOT APPLIED (not a known generated path): $status $path"
    other=$((other + 1))
    continue
  fi
  if [ "$FORCE" != "--force" ] && git -C "$ROOT" ls-files --error-unmatch -- "$path" >/dev/null 2>&1 \
      && ! git -C "$ROOT" diff --quiet HEAD -- "$path"; then
    echo "SKIPPED (uncommitted local changes): $status $path"
    skipped=$((skipped + 1))
    continue
  fi
  case "$status" in
    D)
      rm -f "$ROOT/$path"
      deleted=$((deleted + 1))
      ;;
    *)
      [ -f "$TMP/$path" ] || { echo "MISSING in archive: $path"; skipped=$((skipped + 1)); continue; }
      mkdir -p "$(dirname "$ROOT/$path")"
      cp "$TMP/$path" "$ROOT/$path"
      applied=$((applied + 1))
      ;;
  esac
done < "$CHANGES"

echo
echo "written: $applied, deleted: $deleted, skipped: $skipped, not applied: $other"
echo "results table: $TMP/.regen-out/results.tsv"
cat "$TMP/.regen-out/results.tsv"
echo "unpacked archive kept at: $TMP"

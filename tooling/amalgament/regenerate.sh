#!/usr/bin/env bash
# Regenerate every generated file in this repository, in dependency order.
#
# Run it on a build machine with the Nix dev shell and a migrated database
# (it is heavy), then bring the changed files back into your worktree with
# tooling/amalgament/regenerate-apply.sh <changed.tgz>.
#
# Do not add the runner's `bun` step: this script installs with the frozen
# lockfile first, so a stale bun.lock shows up as a failed check.
# Use a commit instead of WORKTREE to regenerate from committed code only.
#
# Groups run in this order; name some to run only those (space separated):
#
#   locks      bun.lock and Cargo.lock are current (frozen install, --locked)
#   sqlx       root .sqlx offline cache (needs DATABASE_URL on a migrated db)
#   bins       one cargo build of every schema and type export binary
#   tools      DCS tool types alone (not in a full run: api already does it)
#   api        OpenAPI specs, orval web clients, push schema, DCS tool types
#   sdk        packages/sdk specs and generated clients
#   specta     agent fold, agent review, dynamic UI, database SQL, runtime protocol types
#   graphql    static_assets/schema.graphql, web GraphQL types, cache schemas
#   icons      entity icon catalogs
#   deps       workspace-hack and .github/workspace-dep-closures.json
#   workflows  .github/workflows/*.yml and .github/kafka-cluster-topics.json
#
# What to run after a change (a group never runs another one for you):
#
#   a SQL query in Rust, or a migration        sqlx
#   a route, a request or response type        bins api sdk specta
#   an AI tool's input, output or description  bins tools   (or bins api sdk specta)
#   a review, fold, dynamic UI, database SQL
#     or runtime protocol type                 bins specta
#   a GraphQL type or resolver                 bins graphql
#   a .graphql operation in the web app        bins graphql
#   any Cargo.toml                             locks deps
#   any package.json                           locks
#   a workflow generator or a Kafka topic      workflows
#   an entity icon                             icons
#
# api, tools, specta and graphql need the binaries that bins builds in the
# same run. sdk reads the specs api wrote (the committed ones are enough) and
# must be followed by specta, which writes one file under packages/sdk/generated.
# bins compiles against the committed .sqlx cache unless sqlx ran first, so
# after a query change run sqlx with it or before it.
#
# A full run took 55 minutes with warm dependencies before two builds were
# folded into one (not measured since). Two shorter runs cover everything, if
# the first is applied and committed before the second:
#   sh:bash tooling/amalgament/regenerate.sh locks sqlx deps workflows
#   sh:SQLX_OFFLINE=true bash tooling/amalgament/regenerate.sh bins api sdk specta graphql icons
#
# Output: one "RESULT" line per generator and check with its exit code, the
# table again at the end, and exit 1 if any generator or check failed.
# `precheck` lines only record whether a file was stale before regeneration;
# they never fail the run. Logs and the list of changed files are written to
# .regen-out/ (collected by the runner, never committed).
#
# Not covered, because they need nix: flake.lock and the node_modules hash
# (`just update-node-modules-hash`). Not covered, because it needs git history:
# `cargo x graphql-schema-compat` (run it in a real checkout).
# Test-only queries are not cached on purpose (docs/development/database.md).

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

ALL_GROUPS="locks sqlx bins tools api sdk specta graphql icons deps workflows"
DEFAULT_GROUPS="locks sqlx bins api sdk specta graphql icons deps workflows"
GROUPS_WANTED="${*:-$DEFAULT_GROUPS}"
for g in $GROUPS_WANTED; do
  case " $ALL_GROUPS " in
    *" $g "*) ;;
    *) echo "unknown group: $g (known: $ALL_GROUPS)"; exit 2 ;;
  esac
done
wanted() { case " $GROUPS_WANTED " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }

OUT="$ROOT/.regen-out"
rm -rf "$OUT"
mkdir -p "$OUT/logs"
RESULTS="$OUT/results.tsv"
: > "$RESULTS"
FAILED=0

# run <kind> <name> <command...>   kind: gen | check | precheck
run() {
  local kind="$1" name="$2"
  shift 2
  local log="$OUT/logs/$name.log" start code
  start=$(date +%s)
  echo
  echo "=== [$kind] $name: $*"
  ( "$@" ) > "$log" 2>&1
  code=$?
  tail -n 40 "$log"
  printf '%s\t%s\t%s\t%ss\n' "$kind" "$name" "$code" "$(( $(date +%s) - start ))" >> "$RESULTS"
  echo "RESULT $kind $name exit=$code"
  if [ "$code" -ne 0 ] && [ "$kind" != "precheck" ]; then FAILED=1; fi
  return "$code"
}

# The runner uploads no .git directory. A throwaway repository records the
# tree before generation, so the change list is exact (added, modified and
# deleted) and files that were only touched are left out.
BASELINE=0
if [ ! -e .git ]; then
  BASELINE=1
  git init -q .
  printf '.regen-out/\n/target\n' >> .git/info/exclude
  git add -A >/dev/null 2>&1
  git -c user.name=regen -c user.email=regen@localhost commit -q -m baseline >/dev/null
  echo "baseline recorded: $(git ls-files | wc -l) files"
fi

# Some generators look for binaries in <repo>/target/debug even when cargo
# builds elsewhere.
if [ -n "${CARGO_TARGET_DIR:-}" ] && [ ! -e target ]; then
  ln -s "$CARGO_TARGET_DIR" target
fi
BIN_DIR="${CARGO_TARGET_DIR:-$ROOT/target}/debug"
# Generators that are started without `bun run` still call biome by name.
export PATH="$ROOT/apps/web/node_modules/.bin:$ROOT/node_modules/.bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"

# JavaScript dependencies: frozen first (that is the lockfile check), then
# unfrozen so the generators can still run when a lockfile is stale.
bun_install() {
  local dir="$1" name="$2"
  if ! run check "$name-frozen" bash -c "cd '$dir' && bun install --frozen-lockfile"; then
    run gen "$name-relock" bash -c "cd '$dir' && bun install"
  fi
}
if wanted locks; then
  bun_install . bun-lock-root
  bun_install packages/sdk bun-lock-sdk
  run check cargo-lock cargo metadata --locked --format-version 1 --no-deps
else
  [ -d node_modules ] || (bun install --frozen-lockfile || bun install) > "$OUT/logs/bun-install-root.log" 2>&1
  [ -d packages/sdk/node_modules ] || (cd packages/sdk && (bun install --frozen-lockfile || bun install)) > "$OUT/logs/bun-install-sdk.log" 2>&1
fi

# 1. sqlx offline cache: the repository recipe (tooling/just/sqlx.just prepare_db).
SQLX_FRESH=0
if wanted sqlx; then
  if [ -z "${DATABASE_URL:-}" ]; then
    run gen sqlx-prepare bash -c 'echo "DATABASE_URL is not set: add the migrate step and run on the runner"; exit 1'
  elif run gen sqlx-prepare cargo sqlx prepare --workspace -- --workspace --exclude sync_service --all-features; then
    SQLX_FRESH=1
  fi
  echo "root .sqlx entries: $(find .sqlx -name 'query-*.json' | wc -l)"
fi

# Rust builds below use the offline cache, as CI does, which also proves the
# cache is complete for these binaries. If the cache was not regenerated in
# this run and a live database is present, they use the database instead;
# start the script with SQLX_OFFLINE=true to force the committed cache
# (sh:SQLX_OFFLINE=true bash tooling/amalgament/regenerate.sh bins api ...).
if [ "${SQLX_OFFLINE:-}" = true ] || [ "$SQLX_FRESH" = 1 ] || [ -z "${DATABASE_URL:-}" ]; then
  export SQLX_OFFLINE=true
  echo "Rust builds: SQLX_OFFLINE=true"
else
  echo "Rust builds: live database (the offline cache was not regenerated in this run)"
fi

# 2. Every export binary in one cargo invocation (same set as CI's
# "Build schema binaries", plus the ones the justfiles build one by one).
build_bins() {
  local openapi_bins
  read -ra openapi_bins <<< "$(cd apps/web && bun scripts/generate-api-schema.ts --print-cargo-bins)"
  # Each build goes on after a failure, so one crate that does not compile
  # costs only its own generator.
  local code=0
  # No --package here, as in CI: features resolve across the workspace, so
  # this one build also serves the cargo build inside gen-tools.
  cargo build --keep-going "${openapi_bins[@]}" --bin gen_tool_schemas \
    --bin agent_fold_types --bin export_review_types \
    --bin graphql_schema --bin export_types || code=1
  return "$code"
}
# The two binaries behind a `cli` feature. Built by the specta group, after
# the tool and API generators, so their feature set never sits between two
# workspace-wide builds.
build_cli_bins() {
  local code=0
  cargo build -p dynamic_ui --features cli --bin export_view_types || code=1
  cargo build -p database_sql --features cli --bin database_sql_types || code=1
  return "$code"
}
if wanted bins; then
  run gen build-export-bins build_bins
fi

# 3. OpenAPI specs and web clients. gen-api also runs gen-tools for
# document-cognition (about four minutes of the step) and then formats
# everything under service-clients with biome. The tools group runs gen-tools
# alone, with its output visible, and formats what it wrote.
if wanted tools; then
  run gen gen-tools bash -c "cd apps/web && bun run gen-tools && bunx biome check --write --unsafe src/lib/service-clients/service-cognition/generated/tools"
fi
if wanted api; then
  run gen gen-api bash -c "cd apps/web && OPENAPI_BINS_DIR='$BIN_DIR' bun run gen-api"
fi

# 4. Public SDK: copy the specs gen-api wrote, regenerate the clients, then
# the repository's own endpoint coverage check.
if wanted sdk; then
  run gen sdk-sync-specs bash -c "cd packages/sdk && bun run sync-specs"
  run gen sdk-generate bash -c "cd packages/sdk && bun run generate"
  run check sdk-coverage bash -c "cd packages/sdk && bun run coverage"
  # The hand-written SDK against the clients just regenerated.
  run check sdk-type-check bash -c "cd packages/sdk && bun run check"
  # The generator crates/code_mode_assets/build.rs runs at compile time. It
  # type-checks the hand-written SDK against the clients just regenerated, so
  # a failure here means the next Rust build of that crate fails too.
  run check code-mode-assets bash -c 'd=$(mktemp -d) && bun packages/code-mode-sdk/scripts/generate.ts "$d"; c=$?; rm -rf "$d"; exit $c'
fi

# 5. Specta type exports, formatted with biome as the apps/web justfile does.
specta() {
  local bin="$1"
  shift
  "$BIN_DIR/$bin" || return 1
  (cd apps/web && bunx biome format --write "$@")
}
if wanted specta; then
  run gen build-cli-bins build_cli_bins
  run gen agent-fold-types specta agent_fold_types \
    src/lib/service-clients/service-agent-fold/generated/types.ts
  run gen agent-review-types specta export_review_types \
    src/lib/service-clients/service-agent-reviews/generated/types.ts
  run gen dynamic-ui-types specta export_view_types \
    src/features/dynamic-ui/generated/types.ts ../../packages/lexical-core/generated/dynamic-ui.ts
  run gen database-sql-types specta database_sql_types \
    src/lib/core/database-sql/generated/types.ts
  run gen runtime-protocol-types "$BIN_DIR/export_types"
fi

# 6. GraphQL: SDL from Rust, then the web types and cache schemas from the SDL.
if wanted graphql; then
  run gen graphql-sdl "$BIN_DIR/graphql_schema" static_assets/schema.graphql
  run gen gen-graphql bash -c "cd apps/web && bun run gen-graphql"
  # Through `bun run`, which stands in for node: the script calls biome by
  # name, and biome's launcher is a node script.
  run gen cache-people-schema bash -c "cd apps/web && bun run gen-cache-people-schema -- --rust"
  run check check-cache-people-schema bash -c "cd apps/web && bun run check-cache-people-schema"
  run check check-graphql-cache-schema bash -c "cd apps/web && bun run check-graphql-cache-schema"
fi

# 7. Entity icon catalogs.
if wanted icons; then
  run precheck entity-icons-before bash -c "cd apps/web && bun ../../tooling/icons/generate-entity-icons.ts --check"
  run gen entity-icons bash -c "cd apps/web && bun ../../tooling/icons/generate-entity-icons.ts"
  run check entity-icons-check bash -c "cd apps/web && bun ../../tooling/icons/generate-entity-icons.ts --check"
fi

# 8. workspace-hack and the dependency closure map (`just hakari`). When the
# hack crate's contents change, the first pass verifies feature unification
# against the graph it read before writing and stops before the closure map;
# a second pass on the written files settles it. The check after it decides.
deps_gen() {
  cargo run -p xtask -- deps || cargo run -p xtask -- deps
}
if wanted deps; then
  run precheck deps-before cargo run -p xtask -- deps --check
  run gen deps deps_gen
  run check deps-check cargo run -p xtask -- deps --check
  run check cargo-lock-after-deps cargo metadata --locked --format-version 1 --no-deps
fi

# 9. Workflow YAML and Kafka topics (what check_generated.yml verifies).
if wanted workflows; then
  run precheck workflows-before cargo run -p xtask -- workflows --check
  run gen workflows cargo run -p xtask -- workflows
  run check workflows-check cargo run -p xtask -- workflows --check
  run precheck kafka-topics-before cargo run -p xtask -- kafka-topics --check
  run gen kafka-topics cargo run -p xtask -- kafka-topics
  run check kafka-topics-check cargo run -p xtask -- kafka-topics --check
fi

# Exact change list against the baseline.
if [ "$BASELINE" = 1 ]; then
  git add -A >/dev/null 2>&1
  git diff --cached --name-status --no-renames HEAD > "$OUT/changes.txt"
  git diff --cached --shortstat HEAD > "$OUT/shortstat.txt"
  echo
  echo "changed against the baseline: $(wc -l < "$OUT/changes.txt") files ($(cat "$OUT/shortstat.txt"))"
  awk -F'\t' '{ n = split($2, p, "/"); d = p[1]; if (n > 1) d = d "/" p[2]; if (n > 2) d = d "/" p[3]; c[$1 " " d]++ } END { for (k in c) print c[k], k }' \
    "$OUT/changes.txt" | sort -k3 | head -80
fi

echo
echo "==== regeneration results (kind, name, exit code, seconds) ===="
cat "$RESULTS"
if [ "$FAILED" -ne 0 ]; then
  echo "FAILED: at least one generator or check exited non-zero"
  exit 1
fi
echo "OK: every generator and check passed"

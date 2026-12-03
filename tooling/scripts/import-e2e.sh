#!/usr/bin/env bash
# Run the CRM import end-to-end suite (the real connect, read, plan and
# write code against crates/composio_fake) on a throwaway Postgres.
#
#   tooling/scripts/import-e2e.sh                     # the suite
#   tooling/scripts/import-e2e.sh --include-ignored   # plus the known gaps
#
# Postgres: pgvector/pgvector:pg18 in Docker when a daemon answers, otherwise
# a local initdb (Homebrew postgresql with pgvector) in a temp directory. It
# is created, migrated (macrodb and template1) and removed on exit. Nothing
# here needs Deno, Doppler, secrets or network access: HTTP(S)_PROXY points at
# a closed port so any request to a host other than 127.0.0.1 fails.
#
# Env: IMPORT_E2E_PG_PORT (default 55479), CARGO_TARGET_DIR (respected).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
port="${IMPORT_E2E_PG_PORT:-55479}"
url="postgres://user:password@127.0.0.1:${port}"
container=""
datadir=""

cleanup() {
  if [ -n "$container" ]; then
    docker rm -f "$container" >/dev/null 2>&1 || true
  fi
  if [ -n "$datadir" ]; then
    pg_ctl -D "$datadir/data" -m immediate stop >/dev/null 2>&1 || true
    rm -rf "$datadir"
  fi
}
trap cleanup EXIT

settings=(-c max_locks_per_transaction=8192 -c max_connections=300 -c fsync=off
  -c synchronous_commit=off -c full_page_writes=off)

if docker info >/dev/null 2>&1; then
  container="import-e2e-pg-${port}"
  docker rm -f "$container" >/dev/null 2>&1 || true
  docker run -d --name "$container" -e POSTGRES_USER=user -e POSTGRES_PASSWORD=password \
    -p "127.0.0.1:${port}:5432" pgvector/pgvector:pg18 postgres "${settings[@]}" >/dev/null
  echo "Postgres: docker pgvector/pgvector:pg18 on ${port}"
elif command -v initdb >/dev/null 2>&1; then
  datadir="$(mktemp -d /tmp/import-e2e-pg.XXXXXX)"
  initdb -D "$datadir/data" -U user --auth=trust >/dev/null
  pg_ctl -D "$datadir/data" -o "-p ${port} -k '' -h 127.0.0.1 ${settings[*]}" \
    -l "$datadir/log" start >/dev/null
  echo "Postgres: local $(postgres --version) on ${port}"
else
  echo "Neither a Docker daemon nor initdb is available for a throwaway Postgres." >&2
  exit 1
fi

for _ in $(seq 1 60); do
  if psql "${url}/postgres" -c 'select 1' >/dev/null 2>&1; then
    break
  fi
  sleep 1
done
psql "${url}/postgres" -qc 'create database macrodb' >/dev/null
(
  cd "$root/crates/macro_db_client"
  sqlx migrate run --database-url "${url}/macrodb" >/dev/null
  # Every #[sqlx::test] database is cloned from template1, so migrate it once.
  sqlx migrate run --database-url "${url}/template1" >/dev/null
)
echo "Migrated macrodb and template1"

cd "$root"
unset SQLX_OFFLINE
export DATABASE_URL="${url}/macrodb"
export HTTP_PROXY="http://127.0.0.1:9" HTTPS_PROXY="http://127.0.0.1:9"
export http_proxy="$HTTP_PROXY" https_proxy="$HTTPS_PROXY"
export NO_PROXY="127.0.0.1,localhost" no_proxy="127.0.0.1,localhost"

cargo test -p composio_fake
cargo test -p import crm::composio:: -- "$@"

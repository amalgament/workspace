# Shared helpers for the host postgres scripts (backup.sh, restore.sh,
# ../cutover-to-host-postgres.sh). Sourced, not run.
#
# The tools run inside the compose `postgres` container as the superuser over
# its local socket, so no password is involved. The host directory
# $PG_WORK is bind-mounted there at /work; dump files live in it.
#
# Tests set AMALGAMENT_PG_LOCAL=1 to run the same steps with the local
# PostgreSQL binaries against PGHOST/PGPORT (see test-local.sh).

PG_LIB_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
AMG_DIR="$(cd "$PG_LIB_DIR/.." && pwd)"
PG_WORK="${AMALGAMENT_PG_WORK_DIR:-/var/lib/amalgament/pg-work}"
# The image compose runs, for one-off containers (the Neon dump).
PG_IMAGE="$(sed -n 's/^ *image: \(pgvector\/pgvector:.*\)$/\1/p' "$AMG_DIR/compose.yml" | head -1)"

pg_die() { echo "${0##*/}: $*" >&2; exit 1; }
pg_say() { echo "== $*"; }

if [ "${AMALGAMENT_PG_LOCAL:-0}" = 1 ]; then
  pgx() { "$@"; }
  work_path() { echo "$PG_WORK/$1"; }
  pg_init_script() { echo "$PG_LIB_DIR/init.sh"; }
else
  # By label, not through compose: /run/amalgament/env (tmpfs) is empty after
  # a reboot until setup-host.sh renders it, and compose refuses to parse the
  # file without it. The container keeps running either way.
  pg_container() {
    local id
    id="$(docker ps -q --filter label=com.docker.compose.project=amalgament \
      --filter label=com.docker.compose.service=postgres | head -1)"
    [ -n "$id" ] || pg_die "the postgres container is not running"
    echo "$id"
  }
  pgx() { docker exec -i "$(pg_container)" "$@"; }
  work_path() { echo "/work/$1"; }
  pg_init_script() { echo "/amalgament/init.sh"; }
fi

# psql as the superuser in database $1; SQL on stdin or in the remaining args.
psql_db() {
  local db="$1"; shift
  pgx env PGOPTIONS="-c client_min_messages=warning" psql -X -q -At -v ON_ERROR_STOP=1 -U postgres -d "$db" "$@"
}

# The owner role of each database the host serves.
db_owner() {
  case "$1" in
    macrodb) echo macrodb_owner ;;
    fusionauth) echo fusionauth_app ;;
    *) pg_die "unknown database $1 (macrodb or fusionauth)" ;;
  esac
}

# SQL that prints, for every table outside the system schemas, `schema.table|rows`,
# then `_sqlx_migrations|<md5 of version, checksum, success>` when that table
# exists. Exact counts: the databases are small. Runs unchanged on Neon.
COUNTS_SQL="$(cat <<'SQL'
SELECT format('SELECT %L || ''|'' || count(*) FROM %I.%I', n.nspname || '.' || c.relname, n.nspname, c.relname)
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE c.relkind IN ('r', 'p')
  AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'monitoring')
  AND n.nspname NOT LIKE 'pg\_%'
  AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.objid = c.oid AND d.deptype = 'e')
ORDER BY 1 \gexec
SELECT format('SELECT ''_sqlx_migrations|'' || md5(coalesce(string_agg(version || '':'' || encode(checksum, ''hex'') || '':'' || success, '','' ORDER BY version), '''')) FROM %I._sqlx_migrations', n.nspname)
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE c.relname = '_sqlx_migrations' AND c.relkind = 'r' \gexec
SQL
)"

# Number of user tables in database $1 on the host (0 when it does not exist).
user_table_count() {
  if [ "$(psql_db postgres -c "SELECT count(*) FROM pg_database WHERE datname = '$1'")" = 0 ]; then
    echo 0; return
  fi
  psql_db "$1" -c "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relkind IN ('r','p') AND n.nspname NOT IN ('pg_catalog','information_schema','monitoring')
    AND n.nspname NOT LIKE 'pg\_%'
    AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.objid = c.oid AND d.deptype = 'e')"
}

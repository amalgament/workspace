#!/usr/bin/env bash
# Roles and databases of the host postgres service (docs/amalgament-host-postgres.md).
# Idempotent. Runs inside the container: once from /docker-entrypoint-initdb.d
# when the volume is new, and from setup-host.sh on every run, which also
# resets the two role passwords from their secrets.
#
#   init.sh                 roles (passwords from MACRODB_OWNER_PASSWORD and
#                           FUSIONAUTH_APP_PASSWORD), macrodb and fusionauth
#   init.sh db NAME OWNER   only database NAME, owned by OWNER (restore.sh)
#
# Connects as the superuser over the local socket (or PGHOST/PGPORT when set,
# for tests). Passwords reach psql through its environment (\getenv), never
# argv, and the session turns off statement logging so an error cannot log one.
set -euo pipefail

SUPER="${PGUSER:-${POSTGRES_USER:-postgres}}"
psql_super() { PGOPTIONS="${PGOPTIONS:-} -c client_min_messages=warning" psql -X -q -v ON_ERROR_STOP=1 --no-password -U "$SUPER" "$@"; }

# macrodb's migrations create two extensions that are not trusted, so the
# database owner cannot create them; the superuser does it here. vector goes in
# public (its type must resolve there). pg_stat_statements goes in its own
# schema: its views in public would make 0001_baseline.sql see a non-empty
# database and skip the schema on a fresh install. The trusted ones (pg_trgm,
# btree_gin, btree_gist, pgcrypto) are left to the migrations.

ensure_db() { # NAME OWNER
  local name="$1" owner="$2"
  psql_super -d postgres -v name="$name" -v owner="$owner" <<'SQL'
SELECT format('CREATE DATABASE %I OWNER %I', :'name', :'owner')
WHERE NOT EXISTS (SELECT FROM pg_database WHERE datname = :'name') \gexec
SELECT format('ALTER DATABASE %I OWNER TO %I', :'name', :'owner') \gexec
-- Each role reaches only its own database.
SELECT format('REVOKE ALL ON DATABASE %I FROM PUBLIC', :'name') \gexec
SELECT format('GRANT CONNECT, TEMPORARY ON DATABASE %I TO %I', :'name', :'owner') \gexec
SQL
  case "$owner" in
    macrodb_owner)
      psql_super -d "$name" <<'SQL' ;;
CREATE EXTENSION IF NOT EXISTS vector WITH SCHEMA public;
CREATE SCHEMA IF NOT EXISTS monitoring;
CREATE EXTENSION IF NOT EXISTS pg_stat_statements WITH SCHEMA monitoring;
SQL
    fusionauth_app)
      # FusionAuth creates and upgrades its own tables in public.
      psql_super -d "$name" <<<'GRANT ALL ON SCHEMA public TO fusionauth_app;' ;;
  esac
}

if [ "${1:-}" = db ]; then
  [ $# -eq 3 ] || { echo "usage: init.sh db NAME OWNER" >&2; exit 2; }
  ensure_db "$2" "$3"
  exit 0
fi
[ $# -eq 0 ] || { echo "usage: init.sh [db NAME OWNER]" >&2; exit 2; }

: "${MACRODB_OWNER_PASSWORD:?MACRODB_OWNER_PASSWORD is not set (postgres.env)}"
: "${FUSIONAUTH_APP_PASSWORD:?FUSIONAUTH_APP_PASSWORD is not set (postgres.env)}"

psql_super -d postgres <<'SQL'
SET log_statement = 'none';
SET log_min_error_statement = 'panic';
\getenv owner_pw MACRODB_OWNER_PASSWORD
\getenv fa_pw FUSIONAUTH_APP_PASSWORD
SELECT 'CREATE ROLE macrodb_owner' WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'macrodb_owner') \gexec
SELECT 'CREATE ROLE fusionauth_app' WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'fusionauth_app') \gexec
SELECT format('ALTER ROLE macrodb_owner WITH LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS PASSWORD %L', :'owner_pw') \gexec
SELECT format('ALTER ROLE fusionauth_app WITH LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS PASSWORD %L', :'fa_pw') \gexec
SQL

ensure_db macrodb macrodb_owner
ensure_db fusionauth fusionauth_app
echo "init: roles macrodb_owner, fusionauth_app; databases macrodb, fusionauth"

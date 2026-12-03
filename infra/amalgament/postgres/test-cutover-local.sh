#!/usr/bin/env bash
# Local check of ../cutover-to-host-postgres.sh with two throwaway servers, no
# Docker or AWS: a Neon stand-in (roles and extensions as on Neon:
# macrodb_owner owns macrodb, pg_stat_statements in public, fusionauth_app owns
# FusionAuth's tables) and a host stand-in prepared by init.sh.
#
#   infra/amalgament/postgres/test-cutover-local.sh SCRATCH_DIR [NEON_PORT HOST_PORT]
#
# Runs preflight, rehearse, run (dump, restore, compare, flip; setup-host.sh is
# skipped locally), checks the copy, then rollback. Stops both servers.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
AMG="$(cd "$HERE/.." && pwd)"
SCRATCH="${1:?usage: test-cutover-local.sh SCRATCH_DIR [NEON_PORT HOST_PORT]}"
NPORT="${2:-55434}" HPORT="${3:-55435}"
BIN="$(dirname "$(command -v initdb || echo /opt/homebrew/bin/initdb)")"
umask 077
mkdir -p "$SCRATCH"; SCRATCH="$(cd "$SCRATCH" && pwd)"
rm -rf "$SCRATCH"/{neon,host,work,src}
cleanup() { for d in neon host; do "$BIN/pg_ctl" -D "$SCRATCH/$d" -m fast stop >/dev/null 2>&1 || true; done; rm -rf "$SCRATCH"/{neon,host}; }
trap cleanup EXIT
rand() { head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n'; }
SU="$(rand)" OWNER_PW="$(rand)" FA_PW="$(rand)"
printf '%s' "$SU" >"$SCRATCH/su.pw"
for d in neon host; do
  port=$NPORT; [ $d = host ] && port=$HPORT
  "$BIN/initdb" -D "$SCRATCH/$d" -U postgres --auth=scram-sha-256 --pwfile="$SCRATCH/su.pw" -E UTF8 --locale=C.UTF-8 >/dev/null
  "$BIN/pg_ctl" -D "$SCRATCH/$d" -l "$SCRATCH/$d.log" -w \
    -o "-c listen_addresses=127.0.0.1 -c port=$port -c unix_socket_directories='' -c shared_preload_libraries=pg_stat_statements" start >/dev/null
done
export PGPASSFILE="$SCRATCH/pgpass"
{
  for port in $NPORT $HPORT; do
    printf '127.0.0.1:%s:*:postgres:%s\n127.0.0.1:%s:*:macrodb_owner:%s\n127.0.0.1:%s:*:fusionauth_app:%s\n' \
      "$port" "$SU" "$port" "$OWNER_PW" "$port" "$FA_PW"
  done
} >"$PGPASSFILE"
fail() { echo "FAIL: $*" >&2; exit 1; }
ok() { echo "ok: $*"; }
nq() { psql -X -q -At -v ON_ERROR_STOP=1 -h 127.0.0.1 -p "$NPORT" "$@"; }

# Neon stand-in.
nq -U postgres -d postgres <<SQL
CREATE ROLE macrodb_owner LOGIN CREATEDB CREATEROLE PASSWORD '$OWNER_PW';
CREATE ROLE fusionauth_app LOGIN PASSWORD '$FA_PW';
CREATE DATABASE macrodb OWNER macrodb_owner;
CREATE DATABASE fusionauth OWNER macrodb_owner;
SQL
nq -U postgres -d macrodb -c "CREATE EXTENSION vector; CREATE EXTENSION pg_stat_statements; CREATE EXTENSION pg_trgm"
nq -U macrodb_owner -d macrodb <<'SQL'
CREATE TABLE _sqlx_migrations (version bigint PRIMARY KEY, description text NOT NULL, installed_on timestamptz NOT NULL DEFAULT now(),
  success boolean NOT NULL, checksum bytea NOT NULL, execution_time bigint NOT NULL);
INSERT INTO _sqlx_migrations SELECT g, 'm' || g, now(), true, sha384(g::text::bytea), 1 FROM generate_series(1, 50) g;
CREATE TABLE document (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), title text, emb vector(3));
CREATE INDEX ON document USING gin (title gin_trgm_ops);
INSERT INTO document (title, emb) SELECT 'doc ' || g, ARRAY[g, 1, 2]::real[]::vector FROM generate_series(1, 30000) g;
CREATE TABLE "User" (id text PRIMARY KEY, email text);
INSERT INTO "User" SELECT 'u' || g, 'u' || g || '@example.invalid' FROM generate_series(1, 300) g;
SQL
nq -U postgres -d fusionauth -c "GRANT ALL ON SCHEMA public TO fusionauth_app"
nq -U fusionauth_app -d fusionauth -c "CREATE TABLE users (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), username text);
  INSERT INTO users (username) SELECT 'u' || g FROM generate_series(1, 300) g; CREATE TABLE identities (id serial PRIMARY KEY)"

# Host stand-in.
PGHOST=127.0.0.1 PGPORT=$HPORT MACRODB_OWNER_PASSWORD="$OWNER_PW" FUSIONAUTH_APP_PASSWORD="$FA_PW" "$HERE/init.sh" >/dev/null

# Source env files, as the script writes them from Secrets Manager.
mkdir -p "$SCRATCH/src"
printf 'PGHOST=127.0.0.1\nPGPORT=%s\nPGUSER=macrodb_owner\nPGPASSWORD=%s\nPGDATABASE=macrodb\nPGSSLMODE=disable\n' "$NPORT" "$OWNER_PW" >"$SCRATCH/src/macrodb.env"
printf 'PGHOST=127.0.0.1\nPGPORT=%s\nPGUSER=fusionauth_app\nPGPASSWORD=%s\nPGDATABASE=fusionauth\nPGSSLMODE=disable\n' "$NPORT" "$FA_PW" >"$SCRATCH/src/fusionauth.env"
python3 -I -c 'import json,sys; s=json.load(open(sys.argv[1])); s["database"]={"mode":"neon","backup_bucket":"x"}; json.dump(s, open(sys.argv[2],"w"), indent=2)' \
  "$AMG/settings.example.json" "$SCRATCH/settings.json"

export AMALGAMENT_PG_LOCAL=1 AMALGAMENT_PG_WORK_DIR="$SCRATCH/work" PGHOST=127.0.0.1 PGPORT=$HPORT
C=("$AMG/cutover-to-host-postgres.sh")
A=(--settings "$SCRATCH/settings.json" --source-env-dir "$SCRATCH/src")
"${C[@]}" preflight "${A[@]}" >"$SCRATCH/preflight.out" || { cat "$SCRATCH/preflight.out"; fail preflight; }
ok "preflight"
"${C[@]}" rehearse "${A[@]}" >"$SCRATCH/rehearse.out" || { cat "$SCRATCH/rehearse.out"; fail rehearse; }
grep -q 'macrodb: 3 tables, exact counts' "$SCRATCH/rehearse.out" || { cat "$SCRATCH/rehearse.out"; fail "rehearsal compare"; }
[ "$(psql -X -At -U postgres -d postgres -c "SELECT count(*) FROM pg_database WHERE datname LIKE '%_rehearsal'")" = 0 ] || fail "rehearsal databases left behind"
ok "rehearse (dropped its databases)"

"${C[@]}" run "${A[@]}" --binaries /x --web /x >"$SCRATCH/run.out" 2>&1 || { cat "$SCRATCH/run.out"; fail run; }
grep -q 'cutover done' "$SCRATCH/run.out" || fail "run did not finish"
[ "$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["database"]["mode"])' "$SCRATCH/settings.json")" = host ] || fail "mode not flipped"
ls "$SCRATCH/settings.json.before-host-"* >/dev/null || fail "previous settings not kept"
ok "run: restored, counts matched, mode flipped to host"
h() { psql -X -At -h 127.0.0.1 -p "$HPORT" "$@"; }
[ "$(h -U macrodb_owner -d macrodb -c 'SELECT count(*) FROM document')" = 30000 ] || fail "document rows"
[ "$(h -U fusionauth_app -d fusionauth -c "SELECT count(*) FROM users")" = 300 ] || fail "fusionauth rows as fusionauth_app"
h -U fusionauth_app -d fusionauth -c "ALTER TABLE users ADD COLUMN t int" >/dev/null || fail "fusionauth_app cannot alter its tables"
ok "services' roles read and own the copy"
"${C[@]}" run "${A[@]}" --binaries /x --web /x >/dev/null 2>&1 && fail "second run in host mode was not refused"
ok "run refuses in host mode"
"${C[@]}" rollback "${A[@]}" --binaries /x --web /x >/dev/null || fail rollback
[ "$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["database"]["mode"])' "$SCRATCH/settings.json")" = neon ] || fail "rollback mode"
ok "rollback flips back to neon"
"${C[@]}" run "${A[@]}" --binaries /x --web /x >/dev/null 2>&1 && fail "run over a non-empty host database was not refused"
ok "run refuses when the host databases already hold tables"
echo "all cutover checks passed"

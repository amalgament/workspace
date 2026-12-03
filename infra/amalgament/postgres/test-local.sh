#!/usr/bin/env bash
# Local check of init.sh, backup.sh and restore.sh against a throwaway
# PostgreSQL (local binaries with pgvector, TCP only), no Docker:
#
#   infra/amalgament/postgres/test-local.sh SCRATCH_DIR [PORT]
#
# 1. initdb, start on 127.0.0.1:PORT (no socket), run init.sh twice;
# 2. apply every macrodb migration as macrodb_owner (proves the owner needs
#    nothing more), then seed rows, and a FusionAuth-like table as fusionauth_app;
# 3. backup.sh to a directory, restore.sh --into a new name, compare exact row
#    counts and the _sqlx_migrations digest;
# 4. restore.sh refuses a non-empty target, then --replace over macrodb works;
# 5. stops the server and removes the data directory.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../../.." && pwd)"
SCRATCH="${1:?usage: test-local.sh SCRATCH_DIR [PORT]}"
PORT="${2:-55433}"
BIN="$(dirname "$(command -v initdb || echo /opt/homebrew/bin/initdb)")"
DATA="$SCRATCH/pgdata-test"
umask 077
mkdir -p "$SCRATCH"
rm -rf "$DATA" "$SCRATCH/work" "$SCRATCH/dest" "$SCRATCH/stub"
cleanup() { "$BIN/pg_ctl" -D "$DATA" -m fast stop >/dev/null 2>&1 || true; rm -rf "$DATA"; }
trap cleanup EXIT
rand() { head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n'; }
rand >"$SCRATCH/su.pw"
"$BIN/initdb" -D "$DATA" -U postgres --auth=scram-sha-256 --pwfile="$SCRATCH/su.pw" -E UTF8 --locale=C.UTF-8 >/dev/null
"$BIN/pg_ctl" -D "$DATA" -l "$SCRATCH/pg-test.log" -w \
  -o "-c listen_addresses=127.0.0.1 -c port=$PORT -c unix_socket_directories='' -c shared_preload_libraries=pg_stat_statements" start >/dev/null

export PGHOST=127.0.0.1 PGPORT="$PORT" PGPASSFILE="$SCRATCH/pgpass"
export AMALGAMENT_PG_LOCAL=1 AMALGAMENT_PG_WORK_DIR="$SCRATCH/work"
export MACRODB_OWNER_PASSWORD FUSIONAUTH_APP_PASSWORD
MACRODB_OWNER_PASSWORD="$(rand)"; FUSIONAUTH_APP_PASSWORD="$(rand)"
{
  printf '127.0.0.1:%s:*:postgres:%s\n' "$PORT" "$(cat "$SCRATCH/su.pw")"
  printf '127.0.0.1:%s:*:macrodb_owner:%s\n' "$PORT" "$MACRODB_OWNER_PASSWORD"
  printf '127.0.0.1:%s:*:fusionauth_app:%s\n' "$PORT" "$FUSIONAUTH_APP_PASSWORD"
} >"$PGPASSFILE"
ok() { echo "ok: $*"; }
fail() { echo "FAIL: $*" >&2; exit 1; }

"$HERE/init.sh" >/dev/null && "$HERE/init.sh" >/dev/null && ok "init.sh runs twice"
psql -X -U fusionauth_app -d macrodb -c 'select 1' >/dev/null 2>&1 && fail "fusionauth_app reached macrodb"
ok "fusionauth_app cannot connect to macrodb"

M="$REPO/crates/macro_db_client/migrations"
q() { psql -X -q -At -v ON_ERROR_STOP=1 "$@"; }
q -U macrodb_owner -d macrodb -c "CREATE TABLE _sqlx_migrations (version bigint PRIMARY KEY, description text NOT NULL,
  installed_on timestamptz NOT NULL DEFAULT now(), success boolean NOT NULL, checksum bytea NOT NULL, execution_time bigint NOT NULL)"
n=0
for f in $(ls "$M" | grep '\.sql$' | grep -v '\.down\.sql$'); do
  one=-1; head -1 "$M/$f" | grep -q 'no-transaction' && one=
  q $one -U macrodb_owner -d macrodb -f "$M/$f" >/dev/null 2>"$SCRATCH/mig.err" || { cat "$SCRATCH/mig.err" >&2; fail "migration $f as macrodb_owner"; }
  v="${f%%_*}"
  q -U macrodb_owner -d macrodb -c "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
    VALUES ($v, '$f', true, sha384('$f'::bytea), 1)"
  n=$((n + 1))
done
ok "$n migrations applied as macrodb_owner"
q -U macrodb_owner -d macrodb -c "CREATE TABLE zz_roundtrip (id bigserial PRIMARY KEY, body text, emb vector(3));
  INSERT INTO zz_roundtrip (body, emb) SELECT md5(g::text), ARRAY[g, g+1, g+2]::real[]::vector FROM generate_series(1, 20000) g"
q -U fusionauth_app -d fusionauth -c "CREATE TABLE users (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), email text);
  INSERT INTO users (email) SELECT 'u' || g FROM generate_series(1, 500) g"
# A table the root role created, as on Neon: restore must hand it to fusionauth_app.
psql -X -q -U postgres -d fusionauth -c "CREATE TABLE root_made (x int); INSERT INTO root_made VALUES (1)"

"$HERE/backup.sh" --dest "$SCRATCH/dest" >/dev/null
ls "$SCRATCH/dest/hourly/macrodb/"*.dump "$SCRATCH/dest/hourly/fusionauth/"*.dump \
  "$SCRATCH/dest/daily/macrodb/"*.dump "$SCRATCH/dest/daily/fusionauth/"*.dump >/dev/null || fail "first run: hourly and daily dumps"
ok "backup.sh: first run of the day writes hourly and daily dumps"
sleep 1
"$HERE/backup.sh" --dest "$SCRATCH/dest" >/dev/null
[ "$(ls "$SCRATCH/dest/hourly/macrodb" | wc -l | tr -d ' ')" = 2 ] && [ "$(ls "$SCRATCH/dest/daily/macrodb" | wc -l | tr -d ' ')" = 1 ] \
  || fail "second run: one more hourly, no second daily"
ok "backup.sh: later runs that day write hourly only"
sleep 1
"$HERE/backup.sh" --dest "$SCRATCH/dest" >/dev/null
[ "$(ls "$SCRATCH/work/backup/"macrodb-*.dump | wc -l | tr -d ' ')" = 2 ] || fail "local copies not pruned to two"
ok "backup.sh keeps the newest two locally"
"$HERE/backup.sh" --dest "$SCRATCH/dest" --check-fresh 7200 >/dev/null || fail "fresh backup reported stale"
echo $(( $(date +%s) - 3 * 3600 )) >"$SCRATCH/work/backup/last-good"
"$HERE/backup.sh" --dest "$SCRATCH/dest" --check-fresh 7200 >/dev/null 2>"$SCRATCH/stale.err" && fail "stale backup not reported"
grep -q 'ALERT: Amalgament: no recent database backup' "$SCRATCH/stale.err" || fail "stale alert text"
ok "--check-fresh passes when recent, alerts and exits 1 when over two hours old"

# Settings mode with a stub AWS CLI: keys, SSE-KMS, the daily lock, and the SNS alerts.
mkdir -p "$SCRATCH/stub"
cat >"$SCRATCH/stub/aws" <<STUB
#!/bin/bash
echo "\$*" >>"$SCRATCH/stub/calls"
STUB
chmod +x "$SCRATCH/stub/aws"
python3 -I -c 'import json,sys; s=json.load(open(sys.argv[1])); s["database"]={"mode":"host","backup_bucket":"bkt","alert_topic_arn":"arn:aws:sns:us-east-2:1:alerts","backup_kms_key":"alias/bkey"}; json.dump(s,open(sys.argv[2],"w"))' \
  "$HERE/../settings.example.json" "$SCRATCH/stub/settings.json"
rm -f "$SCRATCH/work/backup/last-daily-"*
PATH="$SCRATCH/stub:$PATH" "$HERE/backup.sh" --settings "$SCRATCH/stub/settings.json" >/dev/null
KMS="--server-side-encryption aws:kms --ssekms-key-id alias/bkey --bucket-key-enabled --checksum-algorithm SHA256"
for k in hourly/macrodb hourly/fusionauth; do
  grep -qE "s3api put-object --bucket bkt --key postgres/$k/[a-z]+-[0-9TZ]+\.dump --body .* $KMS\$" "$SCRATCH/stub/calls" \
    || fail "no unlocked SSE-KMS single-part upload to postgres/$k"
done
for k in daily/macrodb daily/fusionauth; do
  grep -qE "s3api put-object --bucket bkt --key postgres/$k/[a-z]+-[0-9TZ]+\.dump --body .* $KMS --object-lock-mode GOVERNANCE --object-lock-retain-until-date 20[0-9-]+T[0-9:]+Z\$" \
    "$SCRATCH/stub/calls" || fail "no locked SSE-KMS upload to postgres/$k"
done
grep -q " s3 cp " "$SCRATCH/stub/calls" && fail "an upload used s3 cp (multipart needs kms:Decrypt)"
ok "settings mode: single-part SSE-KMS uploads to s3://bkt/postgres/{hourly,daily}/<db>/, daily ones locked"
PATH="$SCRATCH/stub:$PATH" "$HERE/backup.sh" --settings "$SCRATCH/stub/settings.json" --alert failed 2>/dev/null
grep -q 'sns publish --topic-arn arn:aws:sns:us-east-2:1:alerts --subject Amalgament: database backup failed' "$SCRATCH/stub/calls" || fail "failure alert not published"
echo $(( $(date +%s) - 3 * 3600 )) >"$SCRATCH/work/backup/last-good"
PATH="$SCRATCH/stub:$PATH" "$HERE/backup.sh" --settings "$SCRATCH/stub/settings.json" --check-fresh 7200 2>/dev/null && fail "stale check passed"
grep -q 'sns publish .*--subject Amalgament: no recent database backup' "$SCRATCH/stub/calls" || fail "stale alert not published"
ok "failure and stale alerts publish to the settings topic"
python3 -I -c 'import json,sys; s=json.load(open(sys.argv[1])); s["database"]["mode"]="neon"; json.dump(s,open(sys.argv[1],"w"))' "$SCRATCH/stub/settings.json"
: >"$SCRATCH/stub/calls"
PATH="$SCRATCH/stub:$PATH" "$HERE/backup.sh" --settings "$SCRATCH/stub/settings.json" >/dev/null
[ ! -s "$SCRATCH/stub/calls" ] || fail "neon mode backed up"
ok "neon mode: backup.sh does nothing"

. "$HERE/lib.sh"
counts() { psql_db "$1" <<<"$COUNTS_SQL"; }
for db in macrodb fusionauth; do
  dump="$(ls -t "$SCRATCH/dest/hourly/$db/"*.dump | head -1)"
  "$HERE/restore.sh" --db "$db" --file "$dump" --into "${db}_rt" >/dev/null
  diff <(counts "$db") <(counts "${db}_rt") >/dev/null || fail "$db counts differ after restore"
  ok "$db round trip: $(counts "$db" | wc -l | tr -d ' ') tables, counts and migration digest equal"
done
counts macrodb | grep -q '^_sqlx_migrations|' || fail "no _sqlx_migrations digest"
[ "$(psql_db fusionauth_rt -c "SELECT pg_get_userbyid(relowner) FROM pg_class WHERE relname = 'root_made'")" = fusionauth_app ] \
  || fail "root_made not handed to fusionauth_app"
ok "fusionauth tables all owned by fusionauth_app after restore"
[ "$(q -U macrodb_owner -d macrodb_rt -c 'SELECT count(*) FROM zz_roundtrip')" = 20000 ] || fail "macrodb_owner cannot read restored data"
ok "macrodb_owner reads the restored database"

dump="$(ls -t "$SCRATCH/dest/hourly/macrodb/"*.dump | head -1)"
"$HERE/restore.sh" --db macrodb --file "$dump" >/dev/null 2>&1 && fail "restore over a non-empty macrodb was not refused"
ok "restore refuses a non-empty target"
before="$(counts macrodb)"
q -U macrodb_owner -d macrodb -c "DELETE FROM zz_roundtrip WHERE id > 100"
"$HERE/restore.sh" --db macrodb --file "$dump" --replace >/dev/null
[ "$(counts macrodb)" = "$before" ] || fail "--replace did not restore the dumped state"
ok "--replace restores macrodb to the dumped state"
psql_db postgres -c "DROP DATABASE macrodb_rt" -c "DROP DATABASE fusionauth_rt"
echo "all checks passed"

#!/usr/bin/env bash
# Restores a custom-format dump (backup.sh, or the cutover's Neon dump) into
# the host postgres service. Run as root on the host.
#
#   restore.sh --db macrodb|fusionauth --file DUMP [--into NAME] [--replace]
#   restore.sh --db ... --from-url-file URLFILE [--into NAME] [--replace]
#   restore.sh --db ... --from-s3 s3://BUCKET/KEY.dump [--into NAME] [--replace]
#
# The dump comes from a local file, or is downloaded first into
# $PG_WORK/restore:
# --from-url-file  a file holding a presigned link made with the break-glass
#                  role (docs/amalgament-host-postgres.md, "Restore"). The
#                  link is read from the file, never put on a command line,
#                  and the file is removed once read.
# --from-s3        with the shell's own AWS credentials. The host's instance
#                  role cannot read or decrypt backups, so on the host this
#                  fails by design; it is for a shell holding break-glass
#                  credentials.
# Backups are encrypted with a KMS key only the break-glass role can decrypt.
# A download refused for that reason stops with a message that says so.
#
# --db      which database the dump is; sets the owner role (macrodb_owner or
#           fusionauth_app) and the target name.
# --into    restore under another name (a rehearsal or a side-by-side check);
#           the services never read it. Drop it afterwards.
# --replace drop the target first. Without it a target holding tables is
#           refused. Stop the services before replacing a live database.
#
# What it checks first: every owner role in the dump exists here, and every
# extension it needs is available. Then it recreates the target database
# (init.sh db), restores in one transaction (all or nothing) without the
# source's grants, hands any FusionAuth table not owned by fusionauth_app to
# it, and analyzes. The dump file must be readable inside the container, so
# a file outside $PG_WORK is copied there first.
set -euo pipefail
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

DB="" FILE="" INTO="" REPLACE=0 FROM_S3="" URL_FILE=""
while [ $# -gt 0 ]; do
  case "$1" in
    --db) DB="$2"; shift 2 ;;
    --file) FILE="$2"; shift 2 ;;
    --from-s3) FROM_S3="$2"; shift 2 ;;
    --from-url-file) URL_FILE="$2"; shift 2 ;;
    --into) INTO="$2"; shift 2 ;;
    --replace) REPLACE=1; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
sources=0; for s in "$FILE" "$FROM_S3" "$URL_FILE"; do [ -z "$s" ] || sources=$((sources + 1)); done
[ -n "$DB" ] && [ "$sources" = 1 ] || {
  echo "usage: restore.sh --db macrodb|fusionauth (--file DUMP | --from-url-file URLFILE | --from-s3 s3://BUCKET/KEY) [--into NAME] [--replace]" >&2
  exit 2
}
HOW="Backups are encrypted with a KMS key that only the
break-glass role (amalgament-backup-breakglass, MFA) can decrypt; the host's instance role never can. Presign the
object with that role and use --from-url-file (docs/amalgament-host-postgres.md, \"Restore\")"
if [ -n "$FROM_S3" ] || [ -n "$URL_FILE" ]; then
  install -d -m 0700 "$PG_WORK/restore"
  ERR="$PG_WORK/restore/download.err"
  if [ -n "$FROM_S3" ]; then
    [[ "$FROM_S3" =~ ^s3://([^/]+)/(.+\.dump)$ ]] || pg_die "--from-s3 takes s3://BUCKET/KEY.dump"
    FILE="$PG_WORK/restore/$(basename "${BASH_REMATCH[2]}")"
    pg_say "download $FROM_S3"
    if ! aws s3api get-object --bucket "${BASH_REMATCH[1]}" --key "${BASH_REMATCH[2]}" "$FILE" >/dev/null 2>"$ERR"; then
      rm -f "$FILE"
      grep -qiE 'AccessDenied|KMS|Forbidden|403' "$ERR" && { rm -f "$ERR"; pg_die "these credentials cannot read or decrypt the backup. $HOW"; }
      cat "$ERR" >&2; rm -f "$ERR"; pg_die "download failed"
    fi
  else
    [ -s "$URL_FILE" ] || pg_die "no link in $URL_FILE"
    url="$(head -1 "$URL_FILE" | tr -d '\r')"
    rm -f "$URL_FILE"
    [[ "$url" =~ ^https://[^/]+/.*\.dump\? ]] || pg_die "$URL_FILE does not hold a presigned https link to a .dump"
    name="${url%%\?*}"; FILE="$PG_WORK/restore/$(basename "$name")"
    pg_say "download $(basename "$name") from a presigned link"
    # The link goes to curl on stdin (-K -), not in argv.
    code="$(printf 'url = "%s"\n' "$url" | curl -sS -K - -o "$FILE" -w '%{http_code}' 2>"$ERR" || true)"
    unset url
    if [ "$code" != 200 ]; then
      rm -f "$FILE"
      [ "$code" = 403 ] && { rm -f "$ERR"; pg_die "the link was refused (HTTP 403): it expired, or was presigned with credentials that cannot decrypt. $HOW"; }
      cat "$ERR" >&2; rm -f "$ERR"; pg_die "download failed (HTTP $code)"
    fi
  fi
  rm -f "$ERR"
fi
OWNER="$(db_owner "$DB")"
TARGET="${INTO:-$DB}"
[[ "$TARGET" =~ ^[a-z_][a-z0-9_]*$ ]] || pg_die "bad database name $TARGET"
[ -s "$FILE" ] || pg_die "no dump at $FILE"

# Make the file visible to the tools (inside the container: under /work).
FILE="$(cd "$(dirname "$FILE")" && pwd)/$(basename "$FILE")"
case "$FILE" in
  "$PG_WORK"/*) REL="${FILE#"$PG_WORK"/}" ;;
  *) install -d -m 0700 "$PG_WORK/restore"; cp "$FILE" "$PG_WORK/restore/"; REL="restore/$(basename "$FILE")" ;;
esac
DUMP="$(work_path "$REL")"

pg_say "check dump $REL"
pgx pg_restore -l "$DUMP" >/dev/null || pg_die "not a readable custom-format dump"
missing_roles="$(
  { pgx pg_restore -f - --schema-only --no-acl "$DUMP" | grep -oE 'OWNER TO [^;]+;' | sed 's/^OWNER TO //; s/;$//; s/"//g' | sort -u; } \
  | while read -r role; do
      [ "$(psql_db postgres -c "SELECT count(*) FROM pg_roles WHERE rolname = '$role'")" = 1 ] || echo "$role"
    done
)"
[ -z "$missing_roles" ] || pg_die "dump objects are owned by roles this server lacks: $(echo $missing_roles)"
missing_ext="$(
  pgx pg_restore -l "$DUMP" | awk '$4 == "EXTENSION" {print $6}' | sort -u \
  | while read -r ext; do
      [ "$(psql_db postgres -c "SELECT count(*) FROM pg_available_extensions WHERE name = '$ext'")" = 1 ] || echo "$ext"
    done
)"
[ -z "$missing_ext" ] || pg_die "dump needs extensions this server lacks: $(echo $missing_ext)"

tables="$(user_table_count "$TARGET")"
if [ "$tables" != 0 ]; then
  [ "$REPLACE" = 1 ] || pg_die "$TARGET already has $tables tables; pass --replace to drop it first"
  pg_say "drop $TARGET"
  psql_db postgres -c "DROP DATABASE \"$TARGET\" WITH (FORCE)"
fi
pg_say "create $TARGET (owner $OWNER)"
pgx env PGUSER=postgres "$(pg_init_script)" db "$TARGET" "$OWNER"

pg_say "restore into $TARGET"
start=$(date +%s)
# init.sh already made the monitoring schema (pg_stat_statements); a dump of
# this server carries it too, so leave that entry out.
install -d -m 0700 "$PG_WORK/restore"
LIST="restore/$TARGET.list"
pgx pg_restore -l "$DUMP" | grep -vE '^[0-9]+; [0-9]+ [0-9]+ SCHEMA - monitoring ' >"$PG_WORK/$LIST"
pgx pg_restore -U postgres -d "$TARGET" --no-acl --single-transaction --exit-on-error \
  -L "$(work_path "$LIST")" "$DUMP"
rm -f "$PG_WORK/$LIST"
if [ "$DB" = fusionauth ]; then
  # FusionAuth upgrades alter its own tables, so it must own all of them.
  psql_db "$TARGET" <<'SQL'
DO $$
DECLARE r record;
BEGIN
  FOR r IN SELECT c.relkind, n.nspname, c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
           WHERE n.nspname = 'public' AND c.relkind IN ('r','p','v','m','S')
             AND pg_get_userbyid(c.relowner) <> 'fusionauth_app'
             AND NOT EXISTS (SELECT FROM pg_depend d WHERE d.objid = c.oid AND d.deptype IN ('a','i','e'))
  LOOP
    EXECUTE format('ALTER %s %I.%I OWNER TO fusionauth_app',
      CASE r.relkind WHEN 'v' THEN 'VIEW' WHEN 'm' THEN 'MATERIALIZED VIEW' WHEN 'S' THEN 'SEQUENCE' ELSE 'TABLE' END,
      r.nspname, r.relname);
  END LOOP;
END $$;
SQL
fi
pgx vacuumdb -U postgres -d "$TARGET" --analyze-only --quiet
pg_say "restored $TARGET in $(( $(date +%s) - start ))s ($(user_table_count "$TARGET") tables)"
case "$FILE" in "$PG_WORK"/restore/*) echo "The dump holds customer data: remove $FILE when done." ;; esac

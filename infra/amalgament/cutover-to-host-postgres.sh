#!/usr/bin/env bash
# Moves macrodb and fusionauth from Neon to the host postgres service, and back.
# Runbook: docs/amalgament-host-postgres.md. Run as root on the host, from the
# checkout setup-host.sh runs from.
#
#   cutover-to-host-postgres.sh preflight --settings S
#   cutover-to-host-postgres.sh rehearse  --settings S
#   cutover-to-host-postgres.sh run       --settings S --binaries B --web W
#   cutover-to-host-postgres.sh rollback  --settings S --binaries B --web W
#
# preflight  settings in neon mode; host postgres healthy with its roles; the
#            host secrets exist; Neon reachable as both roles; Neon's major
#            version not above the host's; Neon's extensions available here.
# rehearse   preflight, then dump Neon live (no downtime, read only), restore
#            under macrodb_rehearsal and fusionauth_rehearsal, compare, drop
#            them, and print the timings. Live writes make small count
#            differences expected; a migrations mismatch fails.
# run        preflight; stop every service that writes (the edge, Kafka,
#            Redis, OpenSearch and postgres stay up); wait until Neon has no
#            client sessions from the workspace roles; dump both databases;
#            restore them over the host's (empty) ones; compare exact row
#            counts per table and the _sqlx_migrations digest against Neon;
#            on a match set database.mode to host (the old settings file is
#            kept beside it) and run setup-host.sh; then check that the
#            services hold sessions on the host and none on Neon.
#            On any failure before the flip, the services restart on Neon.
# rollback   set database.mode back to neon and run setup-host.sh. Writes made
#            on the host after the cutover stay only on the host; see the doc.
#
# Neon credentials come from Secrets Manager (macrodb-url, and
# fusionauth-app-db-password for FusionAuth's role) into 0600 env files in a
# 0700 directory, and reach the tools as PG* variables: never argv, never
# printed. Nothing is written to Neon.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
. "$HERE/postgres/lib.sh"

CMD="${1:-}"; shift || true
SETTINGS="" BIN="" WEB="" SOURCE_ENV_DIR=""
while [ $# -gt 0 ]; do
  case "$1" in
    --settings) SETTINGS="$2"; shift 2 ;;
    --binaries) BIN="$2"; shift 2 ;;
    --web) WEB="$2"; shift 2 ;;
    # Tests only: env files for the source instead of Secrets Manager.
    --source-env-dir) SOURCE_ENV_DIR="$2"; shift 2 ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
case "$CMD" in preflight|rehearse|run|rollback) ;; *)
  echo "usage: cutover-to-host-postgres.sh preflight|rehearse|run|rollback --settings S [--binaries B --web W]" >&2; exit 2 ;;
esac
[ -f "$SETTINGS" ] || pg_die "--settings file not found"
SETTINGS="$(cd "$(dirname "$SETTINGS")" && pwd)/$(basename "$SETTINGS")"
LOCAL="${AMALGAMENT_PG_LOCAL:-0}"
[ "$LOCAL" = 1 ] || [ "$(id -u)" = 0 ] || pg_die "run as root"

setting() { python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1]))
for k in sys.argv[2].split("."): d=(d or {}).get(k)
print("" if d is None else d)' "$SETTINGS" "$1"; }
REGION="$(setting region)"; PREFIX="$(setting secret_prefix)"
MODE="$(setting database.mode)"; MODE="${MODE:-neon}"

umask 077
install -d -m 0700 "$PG_WORK" "$PG_WORK/cutover"
WORK="$(mktemp -d "$PG_WORK/cutover/secrets.XXXXXX")"
# Set by `run` while the services are stopped and the mode is still neon: an
# exit then restarts them on Neon.
STOPPED="" RESTART_ON_EXIT=0
on_exit() {
  local rc=$?
  rm -rf "$WORK"
  if [ "$rc" != 0 ] && [ "$RESTART_ON_EXIT" = 1 ]; then
    echo "cutover stopped before the flip (exit $rc); restarting the services on Neon" >&2
    [ "$LOCAL" = 1 ] || [ -z "$STOPPED" ] || "${COMPOSE[@]}" start $STOPPED >&2 || true
  fi
}
trap on_exit EXIT
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
LOG_DIR="$PG_WORK/cutover/$STAMP"; install -d -m 0700 "$LOG_DIR"
COMPOSE=(docker compose -f "$HERE/compose.yml")
T0=$(date +%s)
elapsed() { echo "$(( $(date +%s) - T0 ))s"; }

# ── Neon access ─────────────────────────────────────────────────────────────
# Writes $WORK/macrodb.env and $WORK/fusionauth.env (PGHOST, PGPORT, PGUSER,
# PGPASSWORD, PGDATABASE, PGSSLMODE).
neon_env() {
  if [ -n "$SOURCE_ENV_DIR" ]; then
    cp "$SOURCE_ENV_DIR/macrodb.env" "$SOURCE_ENV_DIR/fusionauth.env" "$WORK/"; return
  fi
  aws --region "$REGION" secretsmanager get-secret-value --secret-id "${PREFIX}macrodb-url" \
    --query SecretString --output text >"$WORK/macrodb.url"
  aws --region "$REGION" secretsmanager get-secret-value --secret-id "${PREFIX}fusionauth-app-db-password" \
    --query SecretString --output text >"$WORK/fusionauth.pw"
  python3 -I - "$WORK" "$(setting neon.fusionauth_host)" "$(setting neon.fusionauth_database)" \
    "$(setting neon.fusionauth_app_user)" <<'PY'
import pathlib, sys, urllib.parse
work, fa_host, fa_db, fa_user = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4] or "fusionauth_app"
u = urllib.parse.urlsplit((work / "macrodb.url").read_text().strip())
def write(name, host, port, user, password, db):
    for v in (host, user, password, db):
        if not v or "\n" in v:
            sys.exit(f"incomplete connection settings for {name}")
    (work / f"{name}.env").write_text(
        f"PGHOST={host}\nPGPORT={port}\nPGUSER={user}\nPGPASSWORD={password}\nPGDATABASE={db}\nPGSSLMODE=require\n")
write("macrodb", u.hostname, u.port or 5432, urllib.parse.unquote(u.username or ""),
      urllib.parse.unquote(u.password or ""), u.path.lstrip("/"))
write("fusionauth", fa_host, 5432, fa_user, (work / "fusionauth.pw").read_text().strip(), fa_db)
PY
  rm -f "$WORK/macrodb.url" "$WORK/fusionauth.pw"
}

# neon DB CMD...: a PostgreSQL client tool against Neon database DB, in a
# throwaway container of the host's image with $PG_WORK at /work.
neon() {
  local envf="$WORK/$1.env"; shift
  if [ "$LOCAL" = 1 ]; then
    ( while IFS= read -r line; do export "$line"; done <"$envf"; "$@" )
  else
    docker run --rm -i --env-file "$envf" -v "$PG_WORK:/work" "$PG_IMAGE" "$@"
  fi
}
neon_sql() { local db="$1"; shift; neon "$db" psql -X -q -At -v ON_ERROR_STOP=1 "$@"; }

# ── Checks ──────────────────────────────────────────────────────────────────
preflight() {
  pg_say "preflight ($(elapsed))"
  [ "$MODE" = neon ] || pg_die "settings database.mode is $MODE; preflight, rehearse and run expect neon"
  if [ "$LOCAL" != 1 ]; then
    [ "$(docker inspect -f '{{.State.Health.Status}}' "$(pg_container)")" = healthy ] \
      || pg_die "host postgres is not healthy (run setup-host.sh with this checkout first)"
    for sid in postgres-superuser-password postgres-macrodb-owner-password macrodb-host-url fusionauth-app-db-password; do
      aws --region "$REGION" secretsmanager describe-secret --secret-id "$PREFIX$sid" >/dev/null 2>&1 \
        || pg_die "secret $PREFIX$sid does not exist (create-secrets.sh)"
    done
    [ -n "$(setting database.backup_bucket)" ] || pg_die "settings database.backup_bucket is not set"
    [ -n "$(setting database.alert_topic_arn)" ] || pg_die "settings database.alert_topic_arn is not set"
    local free; free=$(df -Pm "$PG_WORK" | awk 'NR==2 {print $4}')
    [ "$free" -gt 5000 ] || pg_die "under 5 GB free at $PG_WORK"
  fi
  for role in macrodb_owner fusionauth_app; do
    [ "$(psql_db postgres -c "SELECT count(*) FROM pg_roles WHERE rolname = '$role' AND rolcanlogin")" = 1 ] \
      || pg_die "host role $role missing (setup-host.sh runs postgres/init.sh)"
  done
  neon_env
  local host_v neon_v db
  host_v="$(psql_db postgres -c 'SHOW server_version_num')"
  for db in macrodb fusionauth; do
    neon_v="$(neon_sql "$db" -c 'SHOW server_version_num')" || pg_die "cannot reach Neon $db"
    [ $(( neon_v / 10000 )) -le $(( host_v / 10000 )) ] \
      || pg_die "Neon $db is PostgreSQL $(( neon_v / 10000 )), newer than the host's $(( host_v / 10000 ))"
    local missing
    missing="$(neon_sql "$db" -c "SELECT extname FROM pg_extension WHERE extname <> 'plpgsql' ORDER BY 1" \
      | while read -r ext; do
          [ "$(psql_db postgres -c "SELECT count(*) FROM pg_available_extensions WHERE name = '$ext'")" = 1 ] || echo "$ext"
        done)"
    [ -z "$missing" ] || pg_die "Neon $db uses extensions the host lacks: $(echo $missing)"
    echo "  Neon $db: PostgreSQL $(( neon_v / 10000 )), $(neon_sql "$db" -c "SELECT pg_size_pretty(pg_database_size(current_database()))")"
  done
  echo "  host: PostgreSQL $(( host_v / 10000 ))"
}

counts_neon() { neon_sql "$1" <<<"$COUNTS_SQL"; }
counts_host() { psql_db "$1" <<<"$COUNTS_SQL"; }

dump_neon() { # DB -> $PG_WORK/cutover/$STAMP/DB.dump
  local start; start=$(date +%s)
  neon "$1" pg_dump -Fc -Z 6 --no-acl -f "$(work_path "cutover/$STAMP/$1.dump")"
  echo "  dumped Neon $1: $(wc -c <"$LOG_DIR/$1.dump" | tr -d ' ') bytes in $(( $(date +%s) - start ))s"
}

# compare DB_SOURCE_FILE DB_HOST_FILE LABEL STRICT
compare() {
  if diff "$1" "$2" >"$LOG_DIR/$3.diff"; then
    echo "  $3: $(grep -vc '^_sqlx_migrations|' "$1") tables, exact counts and migrations digest match"
    return 0
  fi
  echo "  $3 differs (from Neon < > host):"; head -20 "$LOG_DIR/$3.diff" | sed 's/^/    /'
  return 1
}

workspace_sessions_on_neon() { # count of other sessions from the workspace roles
  local total=0 db n
  for db in macrodb fusionauth; do
    n="$(neon_sql "$db" -c "SELECT count(*) FROM pg_stat_activity
      WHERE usename IN ('macrodb_owner', 'fusionauth_app') AND pid <> pg_backend_pid()
        AND backend_type = 'client backend'")"
    total=$(( total + n ))
  done
  echo "$total"
}

# Services that write to either database: everything but the edge and infra.
writers() {
  "${COMPOSE[@]}" ps --services --status running \
    | grep -vxE 'edge|kafka|redis|opensearch|postgres' || true
}

flip_mode() { # MODE
  cp -p "$SETTINGS" "$SETTINGS.before-$1-$STAMP"
  python3 -I - "$SETTINGS" "$1" <<'PY'
import json, sys
path, mode = sys.argv[1], sys.argv[2]
st = json.load(open(path))
st.setdefault("database", {})["mode"] = mode
open(path, "w").write(json.dumps(st, indent=2) + "\n")
PY
  echo "  settings database.mode = $1 (previous file: $SETTINGS.before-$1-$STAMP)"
}

setup_host() {
  [ -n "$BIN" ] && [ -n "$WEB" ] || pg_die "--binaries and --web are required (as for setup-host.sh)"
  if [ "$LOCAL" = 1 ]; then echo "  (local test: setup-host.sh skipped)"; return; fi
  "$HERE/setup-host.sh" --settings "$SETTINGS" --binaries "$BIN" --web "$WEB"
}

# ── Commands ────────────────────────────────────────────────────────────────
case "$CMD" in
  preflight)
    preflight
    echo "preflight ok" ;;

  rehearse)
    preflight
    for db in macrodb fusionauth; do
      pg_say "rehearse $db ($(elapsed))"
      dump_neon "$db"
      "$HERE/postgres/restore.sh" --db "$db" --file "$LOG_DIR/$db.dump" --into "${db}_rehearsal" --replace
      counts_neon "$db" >"$LOG_DIR/$db.neon.counts"
      counts_host "${db}_rehearsal" >"$LOG_DIR/$db.host.counts"
      if ! compare "$LOG_DIR/$db.neon.counts" "$LOG_DIR/$db.host.counts" "$db"; then
        grep -q '_sqlx_migrations' "$LOG_DIR/$db.diff" && pg_die "$db migrations differ"
        echo "  (live writes during the rehearsal explain small row differences)"
      fi
      psql_db postgres -c "DROP DATABASE \"${db}_rehearsal\" WITH (FORCE)"
    done
    rm -f "$LOG_DIR"/*.dump
    echo "rehearsal ok in $(elapsed); a cutover adds stopping the services (under a minute) and setup-host.sh (a few minutes)" ;;

  run)
    [ -n "$BIN" ] && [ -n "$WEB" ] || pg_die "--binaries and --web are required (as for setup-host.sh)"
    preflight
    for db in macrodb fusionauth; do
      [ "$(user_table_count "$db")" = 0 ] || pg_die "host $db already has tables; inspect it, then drop it or use restore.sh --replace"
    done
    RESTART_ON_EXIT=1
    pg_say "stop writers ($(elapsed)); downtime starts"
    if [ "$LOCAL" != 1 ]; then
      STOPPED="$(writers | tr '\n' ' ')"
      [ -n "$STOPPED" ] && "${COMPOSE[@]}" stop -t 30 $STOPPED
      echo "  stopped: $STOPPED"
    fi
    for _ in $(seq 1 12); do
      [ "$(workspace_sessions_on_neon)" = 0 ] && break
      sleep 5
    done
    if [ "$(workspace_sessions_on_neon)" != 0 ]; then
      for db in macrodb fusionauth; do
        neon_sql "$db" -c "SELECT usename, application_name, client_addr, state FROM pg_stat_activity
          WHERE usename IN ('macrodb_owner','fusionauth_app') AND pid <> pg_backend_pid() AND backend_type = 'client backend'" >&2
      done
      pg_die "other clients still hold sessions on Neon (above); stop them first"
    fi
    echo "  no workspace sessions on Neon"
    for db in macrodb fusionauth; do
      pg_say "move $db ($(elapsed))"
      dump_neon "$db"
      counts_neon "$db" >"$LOG_DIR/$db.neon.counts"
      "$HERE/postgres/restore.sh" --db "$db" --file "$LOG_DIR/$db.dump" --replace
      counts_host "$db" >"$LOG_DIR/$db.host.counts"
      compare "$LOG_DIR/$db.neon.counts" "$LOG_DIR/$db.host.counts" "$db" || pg_die "$db does not match Neon"
    done
    pg_say "flip to host ($(elapsed))"
    RESTART_ON_EXIT=0
    flip_mode host
    setup_host
    if [ "$LOCAL" != 1 ]; then
      pg_say "verify ($(elapsed))"
      sleep 10
      for role in macrodb_owner fusionauth_app; do
        n="$(psql_db postgres -c "SELECT count(*) FROM pg_stat_activity WHERE usename = '$role'")"
        echo "  host sessions as $role: $n"
        [ "$n" -gt 0 ] || pg_die "no service is connected to the host as $role"
      done
      n="$(workspace_sessions_on_neon)"
      echo "  workspace sessions on Neon: $n"
      [ "$n" = 0 ] || pg_die "something still writes to Neon; find it before going further"
    fi
    echo "cutover done in $(elapsed); dumps and counts kept in $LOG_DIR" ;;

  rollback)
    [ "$MODE" = host ] || pg_die "settings database.mode is $MODE, not host"
    pg_say "flip to neon ($(elapsed))"
    flip_mode neon
    setup_host
    echo "rollback done in $(elapsed). The host databases are left as they were; writes made on the host since the cutover are not on Neon (see the doc)." ;;
esac

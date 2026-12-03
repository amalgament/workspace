#!/usr/bin/env bash
# Hourly logical backup of the host postgres service: a custom-format,
# compressed pg_dump of macrodb and fusionauth, checked readable, then copied
# to S3 (settings database.backup_bucket):
#   postgres/hourly/<db>/<db>-<UTC time>.dump   every run   (expire after 2 days)
#   postgres/daily/<db>/<db>-<UTC time>.dump    first good run of each UTC day
#                                                            (expire after 30 days)
# The newest two dumps per database also stay in $PG_WORK/backup, so the
# daily EBS snapshot carries a recent logical copy too. A fully good run
# records its time in $PG_WORK/backup/last-good.
#
#   backup.sh --settings S                     back up (amalgament-pg-backup.timer, hourly)
#   backup.sh --settings S --alert failed      publish the failure alert (the unit's OnFailure)
#   backup.sh --settings S --check-fresh 7200  alert when the last good backup is older
#                                              (amalgament-pg-backup-check.timer, hourly)
#   backup.sh --dest DIR [--check-fresh N]     tests: copy to a directory, no alerts
#
# Alerts go to settings database.alert_topic_arn (SNS, emails the owner) with
# fixed text: host, check and time, nothing from the database or the logs.
# In neon database mode there is nothing on the host to back up; it exits 0.
# The host role may only put objects under postgres/ in the bucket, so a
# compromised host cannot read or delete earlier backups.
#
# Encryption: SSE-KMS with settings database.backup_kms_key (required in S3
# mode). The key lets the host encrypt but not decrypt (provision-aws.sh).
# Uploads are single-part (s3api put-object): an SSE-KMS multipart upload
# needs kms:Decrypt, which the host must not have. A single PUT takes up to
# 5 GiB; a larger dump fails loudly (and alerts) rather than switch to
# multipart. Daily copies carry a 30-day governance-mode Object Lock
# (retain-until set per object; the bucket has no default retention, so
# hourly copies stay unlocked and expire after 2 days).
set -euo pipefail
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

SETTINGS="" DEST="" ALERT="" FRESH=""
while [ $# -gt 0 ]; do
  case "$1" in
    --settings) SETTINGS="$2"; shift 2 ;;
    --dest) DEST="$2"; shift 2 ;;
    --alert) ALERT="$2"; shift 2 ;;
    --check-fresh) FRESH="$2"; shift 2 ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
REGION="" TOPIC="" KMS_KEY=""
LOCK_DAYS=30
MAX_PUT=5368709120  # 5 GiB, the single-PUT limit
if [ -n "$SETTINGS" ]; then
  read -r MODE BUCKET REGION TOPIC KMS_KEY < <(python3 -I -c 'import json,sys; s=json.load(open(sys.argv[1])); d=s.get("database") or {}
print(d.get("mode","neon"), d.get("backup_bucket") or "-", s["region"], d.get("alert_topic_arn") or "-", d.get("backup_kms_key") or "-")' "$SETTINGS")
  [ "$TOPIC" != - ] || TOPIC=""
  [ "$KMS_KEY" != - ] || KMS_KEY=""
  if [ "$MODE" != host ]; then echo "database mode is $MODE; nothing on this host to back up"; exit 0; fi
  [ "$BUCKET" != - ] || pg_die "settings database.backup_bucket is not set"
  DEST="${DEST:-s3://$BUCKET/postgres}"
fi
[ -n "$DEST" ] || { echo "usage: backup.sh --settings FILE | --dest DIR" >&2; exit 2; }
LAST_GOOD="$PG_WORK/backup/last-good"

# alert KIND: fixed text per kind.
alert() {
  local subject message host
  host="$(hostname)"
  case "$1" in
    failed)
      subject="Amalgament: database backup failed"
      message="The hourly Postgres backup on $host failed at $(date -u +%FT%TZ). Check: journalctl -u amalgament-pg-backup.service -n 50" ;;
    stale)
      subject="Amalgament: no recent database backup"
      message="The last good Postgres backup on $host is older than $FRESH seconds (checked $(date -u +%FT%TZ)). Check: systemctl list-timers amalgament-pg-backup.timer; journalctl -u amalgament-pg-backup.service -n 50" ;;
    *) pg_die "unknown alert $1" ;;
  esac
  echo "ALERT: $subject. $message" >&2
  if [ -n "$TOPIC" ]; then
    aws ${REGION:+--region "$REGION"} sns publish --topic-arn "$TOPIC" --subject "$subject" --message "$message" >/dev/null
  else
    echo "(no settings database.alert_topic_arn; alert not sent)" >&2
  fi
}

if [ -n "$ALERT" ]; then alert "$ALERT"; exit 0; fi

if [ -n "$FRESH" ]; then
  [[ "$FRESH" =~ ^[0-9]+$ ]] || pg_die "--check-fresh takes seconds"
  last="$(cat "$LAST_GOOD" 2>/dev/null || echo 0)"
  age=$(( $(date +%s) - last ))
  if [ "$age" -gt "$FRESH" ]; then alert stale; exit 1; fi
  echo "last good backup ${age}s ago"
  exit 0
fi

umask 077
install -d -m 0700 "$PG_WORK" "$PG_WORK/backup"
TS="$(date -u +%Y%m%dT%H%M%SZ)"
TODAY="${TS%%T*}"
case "$DEST" in
  s3://*) [ -n "$KMS_KEY" ] || pg_die "settings database.backup_kms_key is not set (alias/example-db-backups)" ;;
esac
retain_until() {
  python3 -I -c 'import datetime,sys; print((datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=int(sys.argv[1]))).strftime("%Y-%m-%dT%H:%M:%SZ"))' "$LOCK_DAYS"
}
put() { # LOCAL_FILE KEY [lock]
  case "$DEST" in
    s3://*)
      local size bucket path lock=()
      size=$(wc -c <"$1" | tr -d ' ')
      [ "$size" -le "$MAX_PUT" ] || pg_die "$2 is $size bytes, over the 5 GiB single-upload limit (see the header: multipart would need kms:Decrypt)"
      path="${DEST#s3://}"; bucket="${path%%/*}"; path="${path#"$bucket"}"; path="${path#/}"
      [ "${3:-}" = lock ] && lock=(--object-lock-mode GOVERNANCE --object-lock-retain-until-date "$(retain_until)")
      # A checksum is required with a retention date; SHA256 also guards the transfer.
      aws ${REGION:+--region "$REGION"} s3api put-object --bucket "$bucket" --key "${path:+$path/}$2" --body "$1" \
        --server-side-encryption aws:kms --ssekms-key-id "$KMS_KEY" --bucket-key-enabled \
        --checksum-algorithm SHA256 ${lock[@]+"${lock[@]}"} >/dev/null ;;
    *) install -d -m 0700 "$(dirname "$DEST/$2")"; cp "$1" "$DEST/$2" ;;
  esac
}
for db in macrodb fusionauth; do
  name="$db-$TS.dump"
  start=$(date +%s)
  pgx pg_dump -U postgres -d "$db" -Fc -Z 6 -f "$(work_path "backup/$name")"
  # Readable end to end: the table of contents parses.
  pgx pg_restore -l "$(work_path "backup/$name")" >/dev/null
  size=$(wc -c <"$PG_WORK/backup/$name" | tr -d ' ')
  put "$PG_WORK/backup/$name" "hourly/$db/$name"
  kinds=hourly
  # The host cannot list the bucket, so it remembers the last daily copy.
  if [ "$(cat "$PG_WORK/backup/last-daily-$db" 2>/dev/null || true)" != "$TODAY" ]; then
    put "$PG_WORK/backup/$name" "daily/$db/$name" lock
    echo "$TODAY" >"$PG_WORK/backup/last-daily-$db"
    kinds="hourly+daily"
  fi
  echo "backed up $db: $name, $size bytes, $(( $(date +%s) - start ))s -> $DEST ($kinds)"
  # Keep the newest two locally.
  ls -1t "$PG_WORK/backup/$db-"*.dump 2>/dev/null | tail -n +3 | while read -r old; do rm -f "$old"; done
done
date +%s >"$LAST_GOOD"

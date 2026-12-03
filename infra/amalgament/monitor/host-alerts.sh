#!/usr/bin/env bash
# Host alerts for the Amalgament workspace, run by systemd timers that
# setup-host.sh installs (docs/amalgament-self-host.md, Monitoring).
#
#   host-alerts.sh disk [--topic ARN --region R]
#     Root filesystem over 80% used: one alert, then quiet until it is back
#     under 75%.
#   host-alerts.sh logs [--topic ARN --region R]
#     Counts log lines naming an allow-listed money or ops alert in the
#     services that emit them since the previous run (at most 6 minutes back).
#     One alert per name, at most once an hour; counts seen in a quiet hour
#     are carried into the next alert.
#   host-alerts.sh http5xx [--topic ARN --region R]
#     Console server errors: counts 5xx answers in the edge proxy's access
#     log since the previous run (at most 6 minutes back) per fixed route
#     group. Alerts at 1 for code-executions and at 5 for any other group,
#     at most once an hour per group; counts in a quiet hour carry over.
#
# Alerts publish to SNS (settings database.alert_topic_arn, the same topic as
# the backup and metadata guard alerts). The text is fixed: host, time, alert
# name, a count, where to look. Log content is never sent: a log line can carry
# words someone else chose, and an owner alert is a channel they must not
# reach.
#
# AMALGAMENT_ALERT_STATE (default /var/lib/amalgament/alerts) holds the state.
set -euo pipefail

STATE="${AMALGAMENT_ALERT_STATE:-/var/lib/amalgament/alerts}"
DISK_ALERT_PCT=80
DISK_CLEAR_PCT=75
LOG_LOOKBACK=360
LOG_QUIET=3600
LOG_SERVICES=(agent_harness_service document_storage_service authentication-service)
# The edge proxy, whose access log (Caddyfile) the http5xx check reads.
EDGE_SERVICE=edge
# Route groups the http5xx check counts. code-executions alerts at 1; the
# rest at HTTP_ALERT_AT server errors in one check.
HTTP_GROUPS=(code-executions notifications agent-harness other)
HTTP_ALERT_AT=5
# Every `alert = "..."` name logged by crates/ and services/, plus two
# messages that mean money or AI stopped working. Add a name here when code
# adds one.
LOG_ALERTS=(
  ai_attempt_written_off
  staff_pending_cost_missing
  ai_prompt_over_recorded_window
  sandbox_running_unfunded
  sandbox_time_written_off
  sandbox_stopped_kept
  sandbox_stopped_idle
  ai_hold_overrun
  prepaid_ai_unfunded_usage
  ai_prompt_over_local_count
  "ai provider account unavailable"
  "automatic credit reload failed"
  "ai gateway out of credit"
)

die() { echo "host-alerts: $*" >&2; exit 2; }

cmd="${1:-}"; [ $# -gt 0 ] && shift
TOPIC="" REGION=""
while [ $# -gt 0 ]; do
  case "$1" in
    --topic) TOPIC="$2"; shift 2 ;;
    --region) REGION="$2"; shift 2 ;;
    *) die "unknown argument $1" ;;
  esac
done
mkdir -p "$STATE"
HOST="$(hostname)"

publish() {
  local subject="$1" message="$2"
  echo "ALERT: $subject. $message" >&2
  if [ -n "$TOPIC" ]; then
    aws ${REGION:+--region "$REGION"} sns publish --topic-arn "$TOPIC" --subject "$subject" --message "$message" >/dev/null \
      || { echo "ERROR: alert not sent" >&2; return 1; }
  else
    echo "(no alert topic; alert not sent)" >&2
  fi
}

disk() {
  local pct flag="$STATE/disk-alerted"
  pct="$(df --output=pcent / | tail -n 1 | tr -dc '0-9')"
  [[ "$pct" =~ ^[0-9]+$ ]] || die "could not read disk use"
  if [ "$pct" -gt "$DISK_ALERT_PCT" ]; then
    if [ ! -e "$flag" ]; then
      publish "Amalgament: host disk ${pct}% full" \
        "The root filesystem on $HOST was ${pct}% full at $(date -u +%FT%TZ). No further disk alert until it is under ${DISK_CLEAR_PCT}%. Check: df -h /; docker system df; du -xh / --max-depth=2 | sort -h | tail"
      touch "$flag"
    fi
  elif [ "$pct" -lt "$DISK_CLEAR_PCT" ]; then
    rm -f "$flag"
  fi
  echo "disk ${pct}% used"
}

# State file name for an alert name: letters, digits and underscores only.
key() { printf '%s' "$1" | tr -c 'A-Za-z0-9_' '_'; }

logs() {
  local now since last logs_file failed=0 svc id
  now="$(date +%s)"
  last="$(cat "$STATE/logs-until" 2>/dev/null || echo 0)"
  [[ "$last" =~ ^[0-9]+$ ]] || last=0
  since=$(( now - LOG_LOOKBACK ))
  [ "$last" -gt "$since" ] && since="$last"
  logs_file="$(mktemp)"
  for svc in "${LOG_SERVICES[@]}"; do
    id="$(docker ps -q --filter label=com.docker.compose.project=amalgament --filter "label=com.docker.compose.service=$svc" | head -n 1)"
    if [ -z "$id" ]; then
      echo "ERROR: no running container for $svc" >&2
      failed=1
      continue
    fi
    docker logs --since "$since" --until "$now" "$id" >>"$logs_file" 2>&1 || { echo "ERROR: docker logs failed for $svc" >&2; failed=1; }
  done
  echo "$now" >"$STATE/logs-until"
  # Only the counts below leave this function; the log text is deleted.
  local counts_file="$logs_file.counts" name
  for name in "${LOG_ALERTS[@]}"; do
    grep -cF -- "$name" "$logs_file" >>"$counts_file" || true
  done
  rm -f "$logs_file"

  local i=0 count pending sent k
  for name in "${LOG_ALERTS[@]}"; do
    i=$(( i + 1 ))
    count="$(sed -n "${i}p" "$counts_file")"
    k="$(key "$name")"
    pending="$(cat "$STATE/log-$k.pending" 2>/dev/null || echo 0)"
    sent="$(cat "$STATE/log-$k.sent" 2>/dev/null || echo 0)"
    [[ "$pending" =~ ^[0-9]+$ ]] || pending=0
    [[ "$sent" =~ ^[0-9]+$ ]] || sent=0
    count=$(( count + pending ))
    [ "$count" -gt 0 ] || continue
    if [ $(( now - sent )) -lt "$LOG_QUIET" ]; then
      echo "$count" >"$STATE/log-$k.pending"
      echo "$name: $count, held (alerted under an hour ago)"
      continue
    fi
    if publish "Amalgament: $name" \
      "$HOST logged \"$name\" $count times since the last alert (checked $(date -u +%FT%TZ)). Check docker logs: docker logs --since 1h <container> 2>&1 | grep -F '$name' (containers: ${LOG_SERVICES[*]})"; then
      echo "$now" >"$STATE/log-$k.sent"
      rm -f "$STATE/log-$k.pending"
    else
      echo "$count" >"$STATE/log-$k.pending"
      failed=1
    fi
  done
  rm -f "$counts_file"
  return "$failed"
}

# Route group of an access-log route (the Caddyfile's access log keeps only
# the first path segment, plus code-executions): a fixed name, never the
# logged text, which a client chose.
route_group() {
  case "$1" in
    /agent-harness/code-executions) echo code-executions ;;
    /notification/) echo notifications ;;
    /agent-harness/) echo agent-harness ;;
    *) echo other ;;
  esac
}

http5xx() {
  local now since last logs_file id failed=0
  now="$(date +%s)"
  last="$(cat "$STATE/http5xx-until" 2>/dev/null || echo 0)"
  [[ "$last" =~ ^[0-9]+$ ]] || last=0
  since=$(( now - LOG_LOOKBACK ))
  [ "$last" -gt "$since" ] && since="$last"
  id="$(docker ps -q --filter label=com.docker.compose.project=amalgament --filter "label=com.docker.compose.service=$EDGE_SERVICE" | head -n 1)"
  [ -n "$id" ] || { echo "ERROR: no running container for $EDGE_SERVICE" >&2; return 1; }
  logs_file="$(mktemp)"
  docker logs --since "$since" --until "$now" "$id" >"$logs_file" 2>&1 || { echo "ERROR: docker logs failed for $EDGE_SERVICE" >&2; failed=1; }
  echo "$now" >"$STATE/http5xx-until"
  # Only counts per fixed group leave here; the log text is deleted.
  local counts_file="$logs_file.counts" route group
  : >"$counts_file"
  while IFS= read -r route; do
    route_group "$route" >>"$counts_file"
  done < <(grep -F '"logger":"http.log.access' "$logs_file" \
    | grep -E '"status":5[0-9]{2}[,}]' \
    | grep -oE '"uri":"[^"]*"' | cut -d'"' -f4 || true)
  rm -f "$logs_file"

  local count pending sent k over
  for group in "${HTTP_GROUPS[@]}"; do
    count="$(grep -cx -- "$group" "$counts_file" || true)"
    k="http5xx-$group"
    pending="$(cat "$STATE/$k.pending" 2>/dev/null || echo 0)"
    sent="$(cat "$STATE/$k.sent" 2>/dev/null || echo 0)"
    [[ "$pending" =~ ^[0-9]+$ ]] || pending=0
    [[ "$sent" =~ ^[0-9]+$ ]] || sent=0
    over="$HTTP_ALERT_AT"
    [ "$group" = code-executions ] && over=1
    if [ "$count" -lt "$over" ]; then
      [ "$count" -gt 0 ] && echo "$group: $count server errors (under $over)"
      continue
    fi
    count=$(( count + pending ))
    if [ $(( now - sent )) -lt "$LOG_QUIET" ]; then
      echo "$count" >"$STATE/$k.pending"
      echo "$group: $count server errors, held (alerted under an hour ago)"
      continue
    fi
    if publish "Amalgament: console server errors ($group)" \
      "$HOST answered $count requests in the $group routes with a 5xx status since the last check (checked $(date -u +%FT%TZ)). Check: docker logs --since 1h <edge container> 2>&1 | grep -F http.log.access | grep -E '\"status\":5'"; then
      echo "$now" >"$STATE/$k.sent"
      rm -f "$STATE/$k.pending"
    else
      echo "$count" >"$STATE/$k.pending"
      failed=1
    fi
  done
  rm -f "$counts_file"
  return "$failed"
}

case "$cmd" in
  disk) disk ;;
  logs) logs ;;
  http5xx) http5xx ;;
  *) echo "usage: host-alerts.sh disk|logs|http5xx [--topic ARN --region R]" >&2; exit 2 ;;
esac

#!/usr/bin/env bash
# Vercel AI Gateway credit balance, run every 10 minutes by the
# amalgament-alert-gateway timer that setup-host.sh installs when inference
# goes through the gateway (settings anthropic_via "vercel";
# docs/amalgament-self-host.md, Monitoring). When the balance reaches zero
# every AI call in the workspace fails.
#
#   gateway-credits.sh [--topic ARN --region R]
#
# Each run:
#   - reads the gateway key from Secrets Manager (amalgament/prod/ai-gateway-api-key,
#     the secret the services' env is rendered from) and GETs
#     https://ai-gateway.vercel.sh/v1/credits (free). The key is held in a
#     shell variable and handed to curl on stdin, never in a command line,
#     a file or the output;
#   - writes CloudWatch metric Amalgament/AIGateway CreditBalance (USD);
#   - alerts on the SNS topic when the balance falls into a lower band:
#     under $10 (LOW_USD), under $2 (VERY_LOW_USD), at or under $0; each band
#     alerts once as it is entered, then a reminder at most every 12 hours
#     (LOW_REMIND) while it stays low; nothing again after it is back at or
#     over $10 until it drops under once more;
#   - alerts when the balance could not be read 3 runs in a row (30 minutes),
#     at most hourly, since a check that silently stops is no alarm.
#
# The text is fixed: host, time, the balance, where to look. The response
# body is never sent or printed beyond the balance.
#
# AMALGAMENT_ALERT_STATE (default /var/lib/amalgament/alerts) holds the state.
# AMALGAMENT_GATEWAY_KEY_FILE, for a check off the host only: read the key
# from that file instead of Secrets Manager.
# AMALGAMENT_GATEWAY_CREDITS_URL overrides the endpoint (tests).
set -euo pipefail

STATE="${AMALGAMENT_ALERT_STATE:-/var/lib/amalgament/alerts}"
URL="${AMALGAMENT_GATEWAY_CREDITS_URL:-https://ai-gateway.vercel.sh/v1/credits}"
SECRET_ID=amalgament/prod/ai-gateway-api-key
LOW_USD=10
VERY_LOW_USD=2
LOW_REMIND=43200
QUIET=3600
FAILS_BEFORE_ALERT=3
NAMESPACE=Amalgament/AIGateway
METRIC=CreditBalance

die() { echo "gateway-credits: $*" >&2; exit 2; }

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
NOW="$(date +%s)"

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

# Whether the last alert of this kind was over $2 (default QUIET) seconds ago.
quiet_over() {
  local sent
  sent="$(cat "$STATE/$1.sent" 2>/dev/null || echo 0)"
  [[ "$sent" =~ ^[0-9]+$ ]] || sent=0
  [ $(( NOW - sent )) -ge "${2:-$QUIET}" ]
}

# The low band a balance is in: 0 (at or under $0), 2 (under VERY_LOW_USD),
# 10 (under LOW_USD); prints nothing when it is not low.
low_band() {
  awk -v b="$1" -v low="$LOW_USD" -v very="$VERY_LOW_USD" \
    'BEGIN { if (b <= 0) print 0; else if (b < very) print 2; else if (b < low) print 10 }'
}

# The balance in USD on stdout, or a failure. The key stays in this function.
read_balance() {
  local key body balance
  if [ -n "${AMALGAMENT_GATEWAY_KEY_FILE:-}" ]; then
    key="$(<"$AMALGAMENT_GATEWAY_KEY_FILE")"
  else
    key="$(aws ${REGION:+--region "$REGION"} secretsmanager get-secret-value \
      --secret-id "$SECRET_ID" --query SecretString --output text 2>/dev/null)" \
      || { echo "ERROR: could not read the gateway key" >&2; return 1; }
  fi
  key="${key//[[:space:]]/}"
  [ -n "$key" ] || { echo "ERROR: the gateway key is empty" >&2; return 1; }
  # printf is a shell builtin: the header reaches curl on stdin, not argv.
  body="$(printf 'Authorization: Bearer %s\n' "$key" \
    | curl -sS --fail --max-time 20 -H @- "$URL" 2>/dev/null)" \
    || { echo "ERROR: the credits request failed" >&2; return 1; }
  unset key
  balance="$(printf '%s' "$body" | grep -oE '"balance"[[:space:]]*:[[:space:]]*"?-?[0-9]+(\.[0-9]+)?' \
    | head -n 1 | grep -oE -- '-?[0-9]+(\.[0-9]+)?$' || true)"
  [ -n "$balance" ] || { echo "ERROR: no balance in the credits answer" >&2; return 1; }
  printf '%s\n' "$balance"
}

failed=0
if balance="$(read_balance)"; then
  rm -f "$STATE/gateway-fails"
  echo "gateway balance \$$balance"
  aws ${REGION:+--region "$REGION"} cloudwatch put-metric-data --namespace "$NAMESPACE" \
    --metric-name "$METRIC" --unit None --value "$balance" >/dev/null \
    || { echo "ERROR: metric not written" >&2; failed=1; }
  band="$(low_band "$balance")"
  if [ -n "$band" ]; then
    prev="$(cat "$STATE/gateway-low.band" 2>/dev/null || echo none)"
    if [ "$prev" = none ] || { [[ "$prev" =~ ^[0-9]+$ ]] && [ "$band" -lt "$prev" ]; } \
      || quiet_over gateway-low "$LOW_REMIND"; then
      if publish "Amalgament: AI Gateway credit low (\$$balance)" \
        "The Vercel AI Gateway balance read by $HOST was \$$balance at $(date -u +%FT%TZ), under \$$LOW_USD. At \$0 every AI call in the workspace fails. Top up in Vercel: AI Gateway, Credits. You will hear again if it drops under \$$VERY_LOW_USD or to \$0, and otherwise in 12 hours while it stays under \$$LOW_USD."; then
        echo "$NOW" >"$STATE/gateway-low.sent"
        echo "$band" >"$STATE/gateway-low.band"
      else
        failed=1
      fi
    else
      echo "low, held (same band, alerted under 12 hours ago)"
    fi
  else
    rm -f "$STATE/gateway-low.sent" "$STATE/gateway-low.band"
  fi
else
  fails="$(cat "$STATE/gateway-fails" 2>/dev/null || echo 0)"
  [[ "$fails" =~ ^[0-9]+$ ]] || fails=0
  fails=$(( fails + 1 ))
  echo "$fails" >"$STATE/gateway-fails"
  failed=1
  if [ "$fails" -ge "$FAILS_BEFORE_ALERT" ] && quiet_over gateway-unread; then
    publish "Amalgament: AI Gateway balance unreadable" \
      "$HOST could not read the Vercel AI Gateway balance $fails checks in a row (checked $(date -u +%FT%TZ)). Check: journalctl -u amalgament-alert-gateway.service -n 20; the secret $SECRET_ID; the gateway's status." \
      && echo "$NOW" >"$STATE/gateway-unread.sent"
  fi
fi
exit "$failed"

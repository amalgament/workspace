#!/usr/bin/env bash
# Tests gateway-credits.sh with stub aws and curl on PATH. Needs only bash,
# coreutils, grep and awk; runs on a laptop or the host.
#
#   infra/amalgament/monitor/test-gateway-credits.sh
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRATCH="$(mktemp -d)"
trap 'rm -rf "$SCRATCH"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
ok() { echo "ok: $*"; }

STUB="$SCRATCH/stub"
mkdir -p "$STUB"
export AMALGAMENT_ALERT_STATE="$SCRATCH/state"
FAKE_KEY=vck_fake_test_key_0123456789
cat >"$STUB/aws" <<STUB
#!/bin/bash
printf '%s\n' "\$*" >>"$SCRATCH/calls"
case "\$*" in
  *secretsmanager*) [ -e "$SCRATCH/no-secret" ] && exit 255; echo "$FAKE_KEY" ;;
esac
STUB
# curl: argv is recorded; the Authorization header must come on stdin.
cat >"$STUB/curl" <<STUB
#!/bin/bash
printf '%s\n' "\$*" >>"$SCRATCH/curl-argv"
header="\$(cat)"
[ "\$header" = "Authorization: Bearer $FAKE_KEY" ] || exit 22
[ -e "$SCRATCH/http-fail" ] && exit 22
cat "$SCRATCH/answer"
STUB
chmod +x "$STUB"/*
run() { PATH="$STUB:$PATH" "$HERE/gateway-credits.sh" --topic arn:aws:sns:us-east-2:1:alerts --region us-east-2 >"$SCRATCH/out" 2>&1 || true; }
published() { grep -c "sns publish" "$SCRATCH/calls" 2>/dev/null || true; }
age_sent() { echo $(( $(date +%s) - ${2:-4000} )) >"$AMALGAMENT_ALERT_STATE/$1.sent"; }

: >"$SCRATCH/calls"
echo '{"balance":"52.40","total_used":"10.00"}' >"$SCRATCH/answer"
run
[ "$(published)" = 0 ] || fail "alerted at \$52.40"
grep -q -- "--region us-east-2 cloudwatch put-metric-data --namespace Amalgament/AIGateway --metric-name CreditBalance --unit None --value 52.40" "$SCRATCH/calls" \
  || fail "metric not written"
ok "balance over \$10: metric written, no alert"

echo '{"balance":"9.99","total_used":"52.41"}' >"$SCRATCH/answer"
run
[ "$(published)" = 1 ] || fail "no alert at \$9.99"
grep -q -- "sns publish --topic-arn arn:aws:sns:us-east-2:1:alerts --subject Amalgament: AI Gateway credit low (\$9.99) --message The Vercel AI Gateway balance" "$SCRATCH/calls" \
  || fail "low alert text"
run
[ "$(published)" = 1 ] || fail "repeated the low alert in the same band"
age_sent gateway-low; run
[ "$(published)" = 1 ] || fail "reminded after an hour (should wait 12 hours)"
age_sent gateway-low 44000; run
[ "$(published)" = 2 ] || fail "no 12-hour reminder while low"
grep -q "otherwise in 12 hours" "$SCRATCH/calls" || fail "reminder text"
ok "under \$10: alerts, then at most every 12 hours in the same band"

echo '{"balance":"1.50"}' >"$SCRATCH/answer"; run
[ "$(published)" = 3 ] || fail "no alert on dropping under \$2"
run
[ "$(published)" = 3 ] || fail "repeated the under-\$2 alert"
echo '{"balance":"-0.40"}' >"$SCRATCH/answer"; run
[ "$(published)" = 4 ] || fail "no alert at or under \$0"
run
[ "$(published)" = 4 ] || fail "repeated the \$0 alert"
echo '{"balance":"1.20"}' >"$SCRATCH/answer"; run
[ "$(published)" = 4 ] || fail "alerted on a rise inside the low range"
ok "each lower band alerts once as it is entered; a rise does not alert"

echo '{"balance":12.5}' >"$SCRATCH/answer"
run
{ [ -e "$AMALGAMENT_ALERT_STATE/gateway-low.sent" ] || [ -e "$AMALGAMENT_ALERT_STATE/gateway-low.band" ]; } && fail "low state kept after recovery"
echo '{"balance":0}' >"$SCRATCH/answer"
run
[ "$(published)" = 5 ] || fail "no alert after dropping under \$10 again"
grep -q -- "--value 0 " "$SCRATCH/calls" || grep -q -- "--value 0$" "$SCRATCH/calls" || fail "numeric balance not read"
ok "recovery clears; a new drop alerts at once"

rm -rf "$AMALGAMENT_ALERT_STATE"; : >"$SCRATCH/calls"
touch "$SCRATCH/http-fail"
run; run
[ "$(published)" = 0 ] || fail "alerted before 3 failed reads"
run
[ "$(published)" = 1 ] || fail "no alert after 3 failed reads"
grep -q "AI Gateway balance unreadable" "$SCRATCH/calls" || fail "unreadable alert text"
run
[ "$(published)" = 1 ] || fail "repeated the unreadable alert within the hour"
rm -f "$SCRATCH/http-fail"; echo '{"balance":"40"}' >"$SCRATCH/answer"; run
[ -e "$AMALGAMENT_ALERT_STATE/gateway-fails" ] && fail "failure count kept after a good read"
touch "$SCRATCH/no-secret"; run
grep -q "could not read the gateway key" "$SCRATCH/out" || fail "secret failure not reported"
rm -f "$SCRATCH/no-secret"
echo '{"error":"x"}' >"$SCRATCH/answer"; run
grep -q "no balance in the credits answer" "$SCRATCH/out" || fail "answer without a balance not refused"
ok "3 failed reads in a row alert, at most hourly; a good read resets"

if grep -qF "$FAKE_KEY" "$SCRATCH/calls" "$SCRATCH/curl-argv" "$SCRATCH/out"; then
  fail "the key reached argv or the output"
fi
ok "the key never reaches argv or the output"

SETUP="$HERE/../setup-host.sh"
bash -n "$SETUP" || fail "setup-host.sh does not parse"
grep -q 'ExecStart=$HERE/monitor/gateway-credits.sh${ALERT_TOPIC:+ --topic $ALERT_TOPIC} --region $REGION' "$SETUP" \
  || fail "gateway unit does not run gateway-credits.sh with the settings topic"
awk '/amalgament-alert-gateway.timer <<UNIT/,/^UNIT$/' "$SETUP" | grep -qx 'OnUnitActiveSec=10min' \
  || fail "gateway timer is not every 10 minutes"
grep -q 'systemctl enable --now amalgament-alert-gateway.timer' "$SETUP" || fail "gateway timer not enabled"
grep -q '"ai gateway out of credit"' "$HERE/host-alerts.sh" || fail "out-of-credit log line not on the allow-list"
ok "setup-host.sh installs the 10-minute gateway timer; the log line is allow-listed"
echo "all gateway credit checks passed"

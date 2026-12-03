#!/usr/bin/env bash
# Instance metadata (IMDS) guard for the Amalgament host
# (docs/amalgament-self-host.md, "Instance role and metadata").
#
# The instance role reaches every Secrets Manager secret the host reads, and
# any container that can reach 169.254.169.254 can take the role's
# credentials. The hop limit stays 2, because 12 Rust services on the compose
# bridge network call AWS with the instance role (S3, SQS, DynamoDB, KMS, SES,
# Secrets Manager). This guard lets only those services through: they hold
# fixed addresses in ALLOW_CIDR on the bridge BRIDGE (compose.yml). Every
# other forwarded packet to the metadata address is rejected. Host processes
# (the SSM agent, generate.py render, backup.sh) do not pass FORWARD and are
# not affected.
#
#   imds-guard.sh plan    print the wanted rules
#   imds-guard.sh show    print the live rules
#   imds-guard.sh check   exit 0 when live == wanted, 1 otherwise
#   imds-guard.sh apply   make live == wanted (idempotent; never opens a gap)
#   imds-guard.sh watch [--topic ARN --region R]
#                         check; on drift log an error, publish a fixed-text
#                         alert to the SNS topic, re-apply, and exit 1
#                         (amalgament-imds-guard-check.timer, every 5 minutes)
#
# Rules live in their own chain, AMG-IMDS, entered from DOCKER-USER, which
# Docker evaluates first in FORWARD and never flushes. The systemd unit
# amalgament-imds-guard.service (setup-host.sh) runs `apply` before Docker
# starts, so containers that restart at boot are covered from their first
# packet.
set -euo pipefail

IMDS=169.254.169.254/32
BRIDGE=amg-internal
ALLOW_CIDR=10.250.0.0/27
CHAIN=AMG-IMDS

die() { echo "imds-guard: $*" >&2; exit 1; }
command -v iptables >/dev/null || die "iptables is not installed"

# The wanted chain body, in `iptables -S` form.
wanted_chain() {
  cat <<EOF
-N $CHAIN
-A $CHAIN -s $ALLOW_CIDR -i $BRIDGE -j RETURN
-A $CHAIN -p tcp -j REJECT --reject-with tcp-reset
-A $CHAIN -j REJECT --reject-with icmp-port-unreachable
EOF
}
wanted_jump() { echo "-A DOCKER-USER -d $IMDS -j $CHAIN"; }

live_chain() { iptables -S "$CHAIN" 2>/dev/null || true; }
live_jump() { iptables -S DOCKER-USER 2>/dev/null | grep -F -- "-j $CHAIN" || true; }

# Checks use `iptables -C` (by meaning, not by how -S prints a rule) plus
# rule counts and positions, so a print-format difference between iptables
# builds cannot make a correct chain look wrong.
chain_ok() {
  iptables -C "$CHAIN" -s "$ALLOW_CIDR" -i "$BRIDGE" -j RETURN 2>/dev/null \
    && iptables -C "$CHAIN" -p tcp -j REJECT --reject-with tcp-reset 2>/dev/null \
    && iptables -C "$CHAIN" -j REJECT --reject-with icmp-port-unreachable 2>/dev/null \
    && [ "$(live_chain | grep -c '^-A ')" = 3 ] \
    && live_chain | sed -n 2p | grep -q -- '-j RETURN' \
    && live_chain | sed -n 4p | grep -q -- 'icmp-port-unreachable'
}
# Exactly one jump, and it comes before anything else in DOCKER-USER.
jump_ok() {
  iptables -C DOCKER-USER -d "$IMDS" -j "$CHAIN" 2>/dev/null \
    && [ "$(live_jump | wc -l | tr -d ' ')" = 1 ] \
    && iptables -S DOCKER-USER | sed -n 2p | grep -qF -- "-j $CHAIN"
}

plan() { wanted_chain; wanted_jump; }
show() { live_chain; live_jump; }
check() { chain_ok && jump_ok; }

apply() {
  iptables -N DOCKER-USER 2>/dev/null || true
  iptables -N "$CHAIN" 2>/dev/null || true
  if ! chain_ok; then
    # Reject everything first, then drop the old rules behind it, then put
    # the allow rule on top: at no point is the chain empty or open.
    iptables -I "$CHAIN" 1 -j REJECT --reject-with icmp-port-unreachable
    while iptables -D "$CHAIN" 2 2>/dev/null; do :; done
    iptables -I "$CHAIN" 1 -p tcp -j REJECT --reject-with tcp-reset
    iptables -I "$CHAIN" 1 -s "$ALLOW_CIDR" -i "$BRIDGE" -j RETURN
  fi
  if ! jump_ok; then
    iptables -I DOCKER-USER 1 -d "$IMDS" -j "$CHAIN"
    # Remove any other copies of the jump (keep the one just inserted at 1).
    while [ "$(live_jump | wc -l | tr -d ' ')" -gt 1 ]; do
      n="$(iptables -S DOCKER-USER | grep -nF -- "-j $CHAIN" | sed -n 2p | cut -d: -f1)"
      iptables -D DOCKER-USER $(( n - 1 ))
    done
  fi
  check || die "rules did not converge; see: iptables -S DOCKER-USER; iptables -S $CHAIN"
  echo "imds-guard: metadata reachable only from $ALLOW_CIDR on $BRIDGE"
}

# A firewall reload or a hand edit can drop the chain; the timer notices,
# alerts and puts it back. The alert is fixed text: host, check, time.
watch() {
  local topic="" region=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --topic) topic="$2"; shift 2 ;;
      --region) region="$2"; shift 2 ;;
      *) die "unknown argument $1" ;;
    esac
  done
  check && return 0
  local host subject message
  host="$(hostname)"
  subject="Amalgament: instance metadata guard was missing"
  message="The instance metadata guard on $host did not match at $(date -u +%FT%TZ); it is being re-applied. Check: journalctl -u amalgament-imds-guard-check.service -n 50; iptables -S DOCKER-USER; iptables -S $CHAIN"
  echo "ERROR: $subject. $message" >&2
  show | sed 's/^/  live: /' >&2
  if [ -n "$topic" ]; then
    aws ${region:+--region "$region"} sns publish --topic-arn "$topic" --subject "$subject" --message "$message" >/dev/null \
      || echo "ERROR: alert not sent" >&2
  else
    echo "(no alert topic; alert not sent)" >&2
  fi
  apply >&2 || true
  return 1
}

cmd="${1:-}"; [ $# -gt 0 ] && shift
case "$cmd" in
  plan) plan ;;
  show) show ;;
  check) check ;;
  apply) [ "$(id -u)" = 0 ] || die "run as root"; apply ;;
  watch) [ "$(id -u)" = 0 ] || die "run as root"; watch "$@" ;;
  *) echo "usage: imds-guard.sh plan|show|check|apply|watch [--topic ARN --region R]" >&2; exit 2 ;;
esac

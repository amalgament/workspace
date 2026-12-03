#!/bin/sh
# The harness the sidecar spawns for each ACP connection: opencode, with the
# session's two values read from the session file the harness wrote when it
# claimed this instance. A pool member runs its sidecar before any session is
# attached, so the values cannot come from the instance environment (agent37
# applies a new environment only on a start, which is what makes a claim slow).
#   /run/amalgament/session.env: EGRESS_URL=<base>  MACRO_SESSION_TOKEN=<msbx.>
# Without the file, the instance environment's MACRO_EGRESS_URL and
# MACRO_SESSION_TOKEN are used (an instance the harness created for its
# session); without either, opencode is not started.
set -eu
SESSION=/run/amalgament/session.env
if [ -r "$SESSION" ]; then
  # Two plain assignments, nothing else is read from the file.
  EGRESS_URL="$(sed -n 's/^EGRESS_URL=//p' "$SESSION" | head -1)"
  MACRO_SESSION_TOKEN="$(sed -n 's/^MACRO_SESSION_TOKEN=//p' "$SESSION" | head -1)"
  export EGRESS_URL MACRO_SESSION_TOKEN
fi
# A runner created for its session (the harness's path) has both in its
# instance environment, under the sandbox's names. opencode reads the server
# URL as {env:EGRESS_URL}, so it must be exported on this path too: unexported,
# opencode sees an empty URL ("Invalid MCP server URL: /mcp/internal") and the
# model gets only `question` and `skill`.
EGRESS_URL="${EGRESS_URL:-${MACRO_EGRESS_URL:-}}"
export EGRESS_URL
: "${EGRESS_URL:?no session: the claim writes $SESSION}"
: "${MACRO_SESSION_TOKEN:?no session: the claim writes $SESSION}"
# The model route and the key are derived, never configured separately: the
# metered route on the egress, authenticated by the session token.
export ANTHROPIC_BASE_URL="${SPIKE_MODEL_URL:-$EGRESS_URL/model/v1}"
export ANTHROPIC_API_KEY="$MACRO_SESSION_TOKEN"
# The harness hands a runner its whole config inline; the image's file is the
# spike's, and both together would merge.
if [ -n "${OPENCODE_CONFIG_CONTENT:-}" ]; then unset OPENCODE_CONFIG; fi
# List the egress server's tools once before opencode starts (at most
# about 50 s: 8 tries, 5 s each, 1 s apart). opencode 2.3.2
# lists each configured MCP server at boot and never again: a prompt waits at
# most 2 s for a server still connecting, and three failed listings in about
# a second drop the server for the life of the process, leaving only its
# built-in `question` and `skill` (checked locally, 2026-11-23). The egress
# answers the session's first listing slowly or not at all while it is cold
# (token mint, first upstream connection), so this lists until each server
# answers, then opencode's own listing finds it warm. A server that never
# answers fails the start (below), never a start without its tools. Nothing is written to
# stdout, which is the ACP channel; the token never becomes an argument.
# Both servers are warmed with the same catalog header the runner config sends
# them (`x-amalgament-catalog: direct`), so the warm listings are the ones
# opencode will be listed (the direct starter set, no code mode), not the full one.
warm() {
  i=0
  while [ "$i" -lt "${MCP_WARM_TRIES:-8}" ]; do
    if printf 'header = "Authorization: Bearer %s"\n' "$MACRO_SESSION_TOKEN" \
      | curl -fsS -K - -m 5 -H 'content-type: application/json' \
          -H 'accept: application/json, text/event-stream' \
          -H "x-amalgament-catalog: ${2:-full}" \
          --data '{"jsonrpc":"2.0","id":"warm","method":"tools/list"}' "$1" 2>/dev/null \
      | grep -q '"result"'; then
      return 0
    fi
    i=$((i + 1))
    sleep 1
  done
  echo "opencode-session: $1 did not list its tools" >&2
  return 1
}
# Both catalogs are readiness dependencies: opencode started without one
# never lists it again, and the model would run the whole session without
# workspace tools. Fail the start instead (exit 75, EX_TEMPFAIL: retriable),
# so the harness sees a failed connection and retries or reports it.
if ! warm "$EGRESS_URL/mcp/internal" direct || ! warm "$EGRESS_URL/mcp-macro" direct; then
  echo "opencode-session: workspace tools are not ready yet; not starting (retriable)" >&2
  exit 75
fi
exec opencode "$@"

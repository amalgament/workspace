#!/bin/sh
# Run the spike natively: fake /model/v1, fake egress MCP, and one opencode ACP
# process driven by acp_driver.py. Nothing leaves this machine.
#   sh run_native.sh <opencode binary> <script.json> <out dir> [config.json]
# Env: PY (python with `websockets`), REPO (macro checkout, for tool text),
# COLD_LIST_MS / LIST_FAILURES (the fake egress's slow or failing first
# listings), SESSION_WRAPPER=1 (start opencode through opencode-session.sh,
# as the image does, instead of directly).
set -eu
OC="$1"; SCRIPT="$2"; OUT="$3"
HERE="$(cd "$(dirname "$0")" && pwd)"
RUNNER="$(cd "$HERE/.." && pwd)"
CONFIG="${4:-$RUNNER/opencode.runner.json}"
PY="${PY:-python3}"
REPO="${REPO:-$(cd "$RUNNER/../../.." && pwd)}"
mkdir -p "$OUT/home" "$OUT/work" "$OUT/dumps"
# A spike-only token: random, in a file, never an argument.
[ -f "$OUT/token" ] || (umask 077; head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' | sed 's/^/msbx./' > "$OUT/token")
MP=${MODEL_PORT:-8790}; EP=${EGRESS_PORT:-8791}
"$PY" "$HERE/fake_model.py" --port "$MP" --log "$OUT/model.jsonl" --token-file "$OUT/token" --dump-dir "$OUT/dumps" ${FIRST_BYTE_MS:+--first-byte-ms "$FIRST_BYTE_MS"} &
FM=$!
"$PY" "$HERE/fake_egress_mcp.py" --port "$EP" --repo "$REPO" --log "$OUT/egress.jsonl" --token-file "$OUT/token" \
  ${COLD_LIST_MS:+--cold-list-ms "$COLD_LIST_MS"} ${LIST_FAILURES:+--list-failures "$LIST_FAILURES"} &
FE=$!
trap 'kill $FM $FE 2>/dev/null || true' EXIT
sleep 1
# The runner's whole environment: a fresh home, the metered route, the session
# token as the model key (as the sandbox does), and no other credential.
SPIKE_SESSION_TOKEN="$(cat "$OUT/token")"
export SPIKE_SESSION_TOKEN
AGENT="$OC acp"; AGENT_PATH="/usr/bin:/bin"
EGRESS_VAR=EGRESS_URL; [ "${PROD_ENV:-0}" = "1" ] && EGRESS_VAR=MACRO_EGRESS_URL
if [ "${SESSION_WRAPPER:-0}" = "1" ]; then
  AGENT="sh $RUNNER/opencode-session.sh acp"; AGENT_PATH="$(dirname "$OC"):/usr/bin:/bin"
fi
env -i PATH="$AGENT_PATH" HOME="$OUT/home" XDG_CONFIG_HOME="$OUT/home/.config" \
  XDG_DATA_HOME="$OUT/home/.local/share" XDG_STATE_HOME="$OUT/home/.local/state" XDG_CACHE_HOME="$OUT/home/.cache" \
  OPENCODE_CONFIG="$CONFIG" OPENCODE_RUNNER_DIR="$RUNNER" OPENCODE_DISABLE_AUTOUPDATE=1 \
  OPENCODE_DISABLE_MODELS_FETCH=1 OPENCODE_DISABLE_CLAUDE_CODE=1 OPENCODE_DISABLE_PROJECT_CONFIG=1 \
  ANTHROPIC_BASE_URL="http://127.0.0.1:$MP/model/v1" ANTHROPIC_API_KEY="$SPIKE_SESSION_TOKEN" \
  "$EGRESS_VAR=http://127.0.0.1:$EP" MACRO_SESSION_TOKEN="$SPIKE_SESSION_TOKEN" SPIKE_ACP_MCP="${SPIKE_ACP_MCP:-1}" \
  SPIKE_MODEL_URL="http://127.0.0.1:$MP/model/v1" SPIKE_SESSION_TOKEN="$SPIKE_SESSION_TOKEN" SPIKE_AGENT_STDERR="$OUT/agent.stderr" \
  "$PY" "$HERE/acp_driver.py" --stdio "$AGENT" --cwd "$OUT/work" \
  --egress "http://127.0.0.1:$EP" --script "$SCRIPT" --label "${LABEL:-native}" | tee "$OUT/results.jsonl"

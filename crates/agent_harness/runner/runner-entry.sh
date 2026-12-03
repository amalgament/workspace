#!/bin/sh
# Start the runner's ACP sidecar as the unprivileged runner user, in
# /workspace. It needs no session yet: opencode-session.sh reads the session
# file, written at claim, each time the sidecar spawns opencode.
#   runner-entry.sh                foreground (image command: local Docker, Modal)
#   runner-entry.sh --background   for a provider whose entrypoint is
#                                  `sleep infinity` (agent37): returns once the
#                                  sidecar answers /ping
# RUNNER_ARM=sandbox switches opencode to the sandbox config, where its own
# shell and file tools run in /workspace (shape b).
# SPIKE_FAKE=1 also starts the spike's fake model and fake egress on loopback;
# they read the session token from the session file on every request.
set -eu
DIR=/etc/amalgament-runner
SESSION_DIR=/run/amalgament
mkdir -p "$SESSION_DIR"
if [ "$(id -u)" = "0" ]; then
  chown root:runner "$SESSION_DIR"; chmod 750 "$SESSION_DIR"
fi
if [ "${RUNNER_ARM:-runner}" = "sandbox" ]; then
  export OPENCODE_CONFIG="$DIR/opencode.sandbox.json"
fi
if [ "${SPIKE_FAKE:-0}" = "1" ]; then
  nohup python3 "$DIR/spike/fake_model.py" --host 127.0.0.1 --port 8790 \
    --log /tmp/model.jsonl --session-file "$SESSION_DIR/session.env" \
    ${FIRST_BYTE_MS:+--first-byte-ms "$FIRST_BYTE_MS"} >/tmp/fake-model.log 2>&1 &
  nohup python3 "$DIR/spike/fake_egress_mcp.py" --host 127.0.0.1 --port 8791 \
    --repo /opt/spike/repo --log /tmp/egress.jsonl --session-file "$SESSION_DIR/session.env" \
    >/tmp/fake-egress.log 2>&1 &
  export SPIKE_MODEL_URL=http://127.0.0.1:8790/model/v1
fi
RUN="acp-sidecar"
if [ "$(id -u)" = "0" ]; then
  RUN="runuser -u runner -m -- acp-sidecar"
  export HOME=/home/runner
fi
if [ "${1:-}" = "--background" ]; then
  nohup $RUN >/tmp/sidecar.log 2>&1 &
  i=0
  until curl -fsS "http://127.0.0.1:${ACP_PORT:-8700}/ping" >/dev/null 2>&1; do
    i=$((i + 1)); [ "$i" -lt 200 ] || { tail -20 /tmp/sidecar.log; exit 1; }
    sleep 0.05
  done
  exit 0
fi
exec $RUN

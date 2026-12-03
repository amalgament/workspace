#!/bin/sh
# Assemble the runner image's build folder: the Dockerfile, the sidecar source
# (no target dir), this folder's config, and, for the spike, its fake model and
# egress with the Code Mode tool text the fake egress serves. Prints the folder.
#   sh stage.sh <out dir>                the spike image
#   sh stage.sh <out dir> --production   the production image: no spike tools
set -eu
HERE="$(cd "$(dirname "$0")" && pwd)"
HARNESS="$(cd "$HERE/.." && pwd)"
REPO="$(cd "$HARNESS/../.." && pwd)"
OUT="$1"
MODE="${2:-spike}"
rm -rf "$OUT"; mkdir -p "$OUT/runner/spike" "$OUT/toolset"
cp "$HERE/Dockerfile" "$OUT/Dockerfile"
(cd "$HARNESS/container" && tar --exclude ./sidecar/target -cf - sidecar) | (cd "$OUT" && tar -xf -)
cp "$HERE/opencode.runner.json" "$HERE/opencode.sandbox.json" "$HERE/RUNNER.md" "$HERE/runner-entry.sh" "$HERE/opencode-session.sh" "$OUT/runner/"
if [ "$MODE" != "--production" ]; then
  cp "$HERE/spike/fake_model.py" "$HERE/spike/fake_egress_mcp.py" "$OUT/runner/spike/"
  cp -R "$REPO/crates/agent_code_mode/src/inbound/toolset/user" "$REPO/crates/agent_code_mode/src/inbound/toolset/shared" "$OUT/toolset/"
fi
echo "$OUT"

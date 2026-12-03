#!/usr/bin/env bash
# What the throwaway test runner has and lacks, for reading test failures
# that come from the runner and not from the code.
#   bash tooling/amalgament/runner-probe.sh
for tool in jq node git docker ssh script caddy deno bun python3 cargo psql redis-cli; do
  if command -v "$tool" >/dev/null 2>&1; then echo "has $tool: $(command -v "$tool")"; else echo "lacks $tool"; fi
done
docker compose version >/dev/null 2>&1 && echo "has docker compose" || echo "lacks docker compose"
git rev-parse --git-dir >/dev/null 2>&1 && echo "source tree is a git checkout" || echo "source tree is not a git checkout"
dir="$(mktemp -d)"
printf '#!/bin/sh\necho ran\n' > "$dir/probe"
chmod 700 "$dir/probe"
"$dir/probe" >/dev/null 2>&1 && echo "a script in the temp directory runs ($dir)" || echo "a script in the temp directory does not run ($dir): exit $?"
echo "TMPDIR=${TMPDIR:-unset} HOME=$HOME user=$(id -un) tty=$(tty 2>&1)"
grep -E ' (/tmp|/) ' /proc/mounts 2>/dev/null | head -5
uname -a

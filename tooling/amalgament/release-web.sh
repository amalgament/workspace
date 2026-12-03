#!/usr/bin/env bash
# Release: the production web build exactly as infra/amalgament/build-web.sh
# runs it, then pack apps/web/dist into the run folder.
set -uo pipefail
LANE="${1:?usage: release-web.sh <lane>}"; OUT="$(ls -dt /cache/out/*-"$LANE"-* | head -1)"
echo "run folder: $OUT"
export DEBIAN_FRONTEND=noninteractive
# No distribution binaryen: its old wasm-opt (108) breaks wasm-bindgen's
# externref table (agent_fold, cache engine failed in the browser, 14e442434
# window). wasm-pack then downloads its own current wasm-opt, as upstream builds do.
(apt-get update -qq && apt-get install -y -qq brotli) > /tmp/apt.log 2>&1; echo "apt exit $?"
command -v just >/dev/null || curl --proto '=https' --tlsv1.2 -sSf https://just.systems/install.sh | bash -s -- --to /usr/local/bin
WP=0.15.1  # the recipes pass --profile, which wasm-pack 0.13 (what the installer script gives) rejects
if ! wasm-pack --version 2>/dev/null | grep -q "$WP"; then
  rm -f /cache/cargo/bin/wasm-pack /root/.cargo/bin/wasm-pack
  for org in drager rustwasm; do
    curl -fsSL "https://github.com/$org/wasm-pack/releases/download/v$WP/wasm-pack-v$WP-x86_64-unknown-linux-musl.tar.gz" | tar -xz -C /tmp \
      && cp /tmp/wasm-pack-v$WP-x86_64-unknown-linux-musl/wasm-pack /usr/local/bin/ && break
  done
  wasm-pack --version 2>/dev/null | grep -q "$WP" || cargo install wasm-pack --version "$WP" --locked
fi
WB="$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/version = "\(.*\)"/\1/p')"
if ! wasm-bindgen --version 2>/dev/null | grep -q "$WB"; then
  curl -fsSL "https://github.com/rustwasm/wasm-bindgen/releases/download/$WB/wasm-bindgen-$WB-x86_64-unknown-linux-musl.tar.gz" | tar -xz -C /tmp \
    && cp /tmp/wasm-bindgen-$WB-x86_64-unknown-linux-musl/wasm-bindgen /usr/local/bin/
fi
rustup target add wasm32-unknown-unknown
just --version; wasm-pack --version; wasm-bindgen --version; (wasm-opt --version 2>/dev/null || echo "wasm-opt: none on PATH, wasm-pack downloads its own"); bun --version
# Record exactly which build tools ran, for the packaging record (they are
# downloaded above without a pinned hash; pinning is on the post-launch list).
for t in just wasm-pack wasm-bindgen wasm-opt bun; do
  p="$(command -v "$t" || true)"
  [ -n "$p" ] && echo "TOOL $t $p sha256=$(sha256sum "$p" | cut -d' ' -f1)" | tee -a "$OUT/build-tools.txt"
done
rm -rf apps/web/dist
bash infra/amalgament/build-web.sh
CODE=$?
echo "BUILD-WEB EXIT $CODE"
if [ -f apps/web/dist/index.html ]; then
  echo "dist files: $(find apps/web/dist -type f | wc -l) size: $(du -sh apps/web/dist | cut -f1)"
  tar -czf "$OUT/web.tar.gz" -C apps/web/dist . && ls -l "$OUT/web.tar.gz" && sha256sum "$OUT/web.tar.gz"
else
  echo "no apps/web/dist/index.html"
fi
exit $CODE

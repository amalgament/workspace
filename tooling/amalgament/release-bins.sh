#!/usr/bin/env bash
# Release build of the binaries infra/amalgament/compose.yml runs,
# against the runner's live migrated database, then pack them into the run folder.
set -uo pipefail
LANE="${1:?usage: release-bins.sh <lane>}"; OUT="$(ls -dt /cache/out/*-"$LANE"-* | head -1)"
echo "run folder: $OUT"; cat /etc/os-release | head -2; ldd --version | head -1; rustc --version
BINS="$(grep -oE '/app/out/[a-z_]+' infra/amalgament/compose.yml | sort -u | sed 's#/app/out/##' | tr '\n' ' ')"
echo "binaries compose runs: $BINS"
PKGS="agent_harness_service authentication_service calendar_service connection_gateway contacts_service document_storage_service document_upload_finalizer_handler email_service image_proxy_service notification_service search_processing_service static_file_service unfurl_service"
ARGS=""; for p in $PKGS; do ARGS="$ARGS -p $p"; done; for b in $BINS; do ARGS="$ARGS --bin $b"; done
echo "+ cargo build --release --keep-going $ARGS"
cargo build --release --keep-going $ARGS
CODE=$?
echo "CARGO EXIT $CODE"
T="$CARGO_TARGET_DIR/release"
BUILT=""
for b in $BINS; do
  if [ -x "$T/$b" ]; then
    BUILT="$BUILT $b"
    glibc="$(objdump -T "$T/$b" | grep -oE 'GLIBC_[0-9.]+' | sort -uV | tail -1)"
    libs="$(ldd "$T/$b" | awk '{print $1}' | tr '\n' ' ')"
    pw="$(grep -aq return_passwordless_code "$T/$b" && echo HAS_PASSWORDLESS_CODE || echo clean)"
    echo "BUILT $b size=$(stat -c %s "$T/$b") newest=$glibc $pw libs: $libs"
  else
    echo "MISSING $b"
  fi
done > "$OUT/binaries.txt"
cat "$OUT/binaries.txt"
if [ -n "$BUILT" ]; then
  tar -czf "$OUT/bin.tar.gz" -C "$T" $BUILT && ls -l "$OUT/bin.tar.gz" && sha256sum "$OUT/bin.tar.gz"
fi
exit $CODE

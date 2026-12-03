#!/usr/bin/env bash
# Creates the Secrets Manager secrets in infra/amalgament/secrets.json that do
# not exist yet, with freshly generated values. Idempotent: an existing secret
# is never read or changed (except to derive a public key from its private
# half). Values are written to a 0700 temp dir and handed to the AWS CLI as
# file:// paths, so they never appear in argv, the terminal or shell history.
#
#   AWS_PROFILE=amalgament ./infra/amalgament/create-secrets.sh [--settings FILE] [--placeholders]
#
# Third-party, Neon and Platform values are skipped and listed as TODO. The
# host Postgres secrets (postgres-*, macrodb-host-url) are generated here.
# --placeholders stores the literal "disabled" for third-party secrets whose
# feature is off here (secrets.json disabled_feature), so the config loaders
# that require them boot; replace them before turning a feature on. A secret
# marked `"placeholder": "random"` gets 32 random bytes instead: it verifies
# signatures (the Stripe webhook), and a known word there would let anyone
# sign. An existing secret is never changed, so an install that already
# stores "disabled" keeps it until the operator replaces it.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SETTINGS="$HERE/settings.json"
PLACEHOLDERS=0
while [ $# -gt 0 ]; do
  case "$1" in
    --settings) SETTINGS="$2"; shift 2 ;;
    --placeholders) PLACEHOLDERS=1; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done

setting() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$SETTINGS" "$1"; }
REGION="$(setting region)"
PREFIX="$(setting secret_prefix)"
APP_ORIGIN="$(setting app_origin)"
aws() { command aws --region "$REGION" "$@"; }

WORK="$(mktemp -d)"
chmod 700 "$WORK"
trap 'rm -rf "$WORK"' EXIT
umask 077

exists() { aws secretsmanager describe-secret --secret-id "$1" >/dev/null 2>&1; }
put_new() { # NAME FILE DESCRIPTION
  aws secretsmanager create-secret --name "$1" --description "$3" \
    --secret-string "file://$2" --tags Key=app,Value=amalgament >/dev/null
  echo "created $1"
}
# Local copy of a secret's value: from this run, or fetched (never printed).
value_file() {
  local f="$WORK/$(echo "$1" | tr '/' '_')"
  if [ ! -s "$f" ]; then
    aws secretsmanager get-secret-value --secret-id "$1" --query SecretString --output text >"$f"
  fi
  echo "$f"
}

TODO=()
# name<TAB>generate<TAB>disabled_feature<TAB>placeholder<TAB>description, in
# file order (a derived secret follows the one it derives from).
while IFS=$'\t' read -r sid gen disabled placeholder desc; do
  name="$PREFIX$sid"
  if exists "$name"; then
    echo "exists  $name"
    continue
  fi
  out="$WORK/$(echo "$name" | tr '/' '_')"
  case "$gen" in
    random_32_bytes_hex)
      head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' >"$out" ;;
    random_32_bytes_base64)
      head -c 32 /dev/urandom | base64 | tr -d '\n' >"$out" ;;
    rsa_2048_private_pem)
      openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "$out" 2>/dev/null ;;
    rsa_2048_public_pem_of:*)
      priv="$(value_file "$PREFIX${gen#rsa_2048_public_pem_of:}")"
      openssl pkey -in "$priv" -pubout -out "$out" ;;
    ssh_ed25519_private)
      ssh-keygen -q -t ed25519 -N '' -C amalgament-preview -f "$WORK/sshkey"
      mv "$WORK/sshkey" "$out"; rm -f "$WORK/sshkey.pub" ;;
    derived_pipedream_webhook_uri)
      src="$(value_file "${PREFIX}pipedream-webhook-secret")"
      { printf '%s/cognition/pipedream/mcp/webhook?secret=' "$APP_ORIGIN"; cat "$src"; } >"$out" ;;
    derived_host_macrodb_url)
      # The host postgres service (compose service `postgres`, init script
      # infra/amalgament/postgres/init.sh). The password is hex.
      src="$(value_file "${PREFIX}postgres-macrodb-owner-password")"
      { printf 'postgres://macrodb_owner:'; tr -d '\n' <"$src"; printf '@postgres:5432/macrodb?sslmode=disable'; } >"$out" ;;
    static_json:*)
      printf '%s' "${gen#static_json:}" >"$out" ;;
    third_party|neon|from_platform)
      if [ "$gen" = third_party ] && [ "$disabled" = True ] && [ "$PLACEHOLDERS" = 1 ]; then
        if [ "$placeholder" = random ]; then
          head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' >"$out"
        else
          printf 'disabled' >"$out"
        fi
      else
        TODO+=("$name  ($gen) $desc")
        continue
      fi ;;
    *) echo "unknown generate kind $gen for $sid" >&2; exit 1 ;;
  esac
  put_new "$name" "$out" "$desc"
done < <(python3 -I -c '
import json, sys
for s in json.load(open(sys.argv[1]))["secrets"]:
    print("\t".join([s["name"], s["generate"], str(s["disabled_feature"]), s.get("placeholder", "fixed"),
                     s["description"].replace("\t", " ")]))
' "$HERE/secrets.json")

if [ ${#TODO[@]} -gt 0 ]; then
  echo
  echo "TODO for the operator (create these with: aws secretsmanager create-secret --name NAME --secret-string file://VALUE_FILE):"
  printf '  %s\n' "${TODO[@]}"
fi

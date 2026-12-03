#!/usr/bin/env bash
# Creates the two Neon secrets create-secrets.sh leaves as TODO:
# macrodb-url (direct, not pooled: sqlx uses prepared statements) and
# fusionauth-db-password (the role in settings neon.fusionauth_user). Values
# go from neonctl to a 0700 temp dir and reach the AWS CLI as file:// paths;
# nothing is printed. Existing secrets are left alone.
#
#   AWS_PROFILE=amalgament ./infra/amalgament/neon-secrets.sh --project-id <neon project> [--settings FILE]
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SETTINGS="$HERE/settings.json"
PROJECT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --settings) SETTINGS="$2"; shift 2 ;;
    --project-id) PROJECT="$2"; shift 2 ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
[ -n "$PROJECT" ] || { echo "--project-id is required" >&2; exit 2; }

get() { python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1]))
for k in sys.argv[2].split("."): d=d[k]
print(d)' "$SETTINGS" "$1"; }
REGION="$(get region)"
PREFIX="$(get secret_prefix)"
MACRODB="$(get neon.macrodb_database)"
FA_USER="$(get neon.fusionauth_user)"
FA_DB="$(get neon.fusionauth_database)"

WORK="$(mktemp -d)"; chmod 700 "$WORK"; trap 'rm -rf "$WORK"' EXIT; umask 077
exists() { aws --region "$REGION" secretsmanager describe-secret --secret-id "$1" >/dev/null 2>&1; }
put_new() { aws --region "$REGION" secretsmanager create-secret --name "$1" --description "$3" \
  --secret-string "file://$2" --tags Key=app,Value=amalgament >/dev/null; echo "created $1"; }

if exists "${PREFIX}macrodb-url"; then echo "exists  ${PREFIX}macrodb-url"; else
  neonctl connection-string --project-id "$PROJECT" --database-name "$MACRODB" --pooled=false >"$WORK/url"
  tr -d '\n' <"$WORK/url" >"$WORK/url1"
  put_new "${PREFIX}macrodb-url" "$WORK/url1" "MacroDB Postgres URL (Neon, direct host)"
fi

if exists "${PREFIX}fusionauth-db-password"; then echo "exists  ${PREFIX}fusionauth-db-password"; else
  neonctl connection-string --project-id "$PROJECT" --database-name "$FA_DB" --role-name "$FA_USER" --pooled=false >"$WORK/fa"
  python3 -I -c 'import sys,urllib.parse; u=urllib.parse.urlsplit(open(sys.argv[1]).read().strip())
open(sys.argv[2],"w").write(urllib.parse.unquote(u.password or ""))' "$WORK/fa" "$WORK/fapw"
  [ -s "$WORK/fapw" ] || { echo "no password in the FusionAuth connection string" >&2; exit 1; }
  put_new "${PREFIX}fusionauth-db-password" "$WORK/fapw" "FusionAuth database password (Neon role ${FA_USER})"
fi

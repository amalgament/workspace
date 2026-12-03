#!/usr/bin/env bash
# Deploys the document sync worker (services/sync-service, wrangler env
# `amalgament`) and copies its secrets from Secrets Manager. Run after
# create-secrets.sh. Secret values go from the AWS CLI straight into
# `wrangler secret put` on stdin; they are never printed or passed as
# arguments.
#
#   AWS_PROFILE=amalgament ./infra/amalgament/deploy-sync-worker.sh
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REGION="${AWS_REGION:-us-east-2}"
PREFIX="${SECRET_PREFIX:-amalgament/prod/}"
cd "$HERE/../../services/sync-service"

# worker secret name <TAB> Secrets Manager id (matches env/generate.py)
SECRETS="SYNC_SERVICE_KEY	internal-api-key
DSS_INTERNAL_AUTH_KEY	internal-api-key
LEXICAL_SERVICE_AUTH_KEY	internal-api-key
DOCUMENT_PERMISSIONS_SECRET	document-permission-jwt"

while IFS=$'\t' read -r _ sid; do
  aws --region "$REGION" secretsmanager describe-secret --secret-id "$PREFIX$sid" >/dev/null \
    || { echo "missing secret $PREFIX$sid; run create-secrets.sh first" >&2; exit 1; }
done <<<"$SECRETS"

npx wrangler d1 migrations apply amalgament-sync-user-peer-mapping --env amalgament --remote
npx wrangler deploy --env amalgament

while IFS=$'\t' read -r name sid; do
  aws --region "$REGION" secretsmanager get-secret-value --secret-id "$PREFIX$sid" \
    --query SecretString --output text | tr -d '\n' | npx wrangler secret put "$name" --env amalgament
done <<<"$SECRETS"

echo "deployed: amalgament-sync (its workers.dev address is in the wrangler output above)"

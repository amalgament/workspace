#!/usr/bin/env bash
# Proves, against a real FusionAuth, that a refresh token from the server-side
# passwordless pair (the identity bridge's sign-in) refreshes and revokes the
# way the MCP OAuth broker uses it. Runs the ignored test
# crates/fusionauth/tests/passwordless_refresh.rs.
#
# Throwaway: a Colima VM (profile below) with Postgres 18 (production's
# version on the host) and FusionAuth at production's image tag, kickstarted
# with an application configured as infra/amalgament/env/kickstart.py
# configures it. Synthetic data only. The VM is stopped and deleted at the
# end, and the Docker context is put back. Record the VM in
# ~/agent-system/index/vms.md before running (agent-system rule).
#
#   infra/amalgament/fusionauth-refresh-proof.sh
#   CARGO_TARGET_DIR=... infra/amalgament/fusionauth-refresh-proof.sh
set -euo pipefail

PROFILE="${PROOF_PROFILE:-fa-refresh-proof}"
PORT="${PROOF_PORT:-19011}"
FUSIONAUTH_IMAGE="fusionauth/fusionauth-app:1.62.1"
POSTGRES_IMAGE="postgres:18"
REPO="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="$(mktemp -d)"
PREVIOUS_CONTEXT="$(docker context show 2>/dev/null || echo default)"

APP_ID="aaaaaaaa-0000-4000-8000-00000000f00d"
TENANT_ID="11111111-1111-4111-8111-111111111111"
EMAIL="refresh-proof@example.com"
# Throwaway values for a VM that is deleted at the end; never printed.
API_KEY="$(openssl rand -hex 32)"
CLIENT_SECRET="$(openssl rand -hex 32)"
DB_PASSWORD="$(openssl rand -hex 16)"
USER_PASSWORD="$(openssl rand -hex 16)"

cleanup() {
  set +e
  if [ -n "${DOCKER_HOST:-}" ]; then
    docker rm -f fa-proof-app fa-proof-db >/dev/null 2>&1
    docker network rm fa-proof >/dev/null 2>&1
  fi
  unset DOCKER_HOST
  colima stop --profile "$PROFILE" >/dev/null 2>&1
  # --data: Colima otherwise keeps the container runtime's disk for the profile.
  colima delete --profile "$PROFILE" --data --force >/dev/null 2>&1
  docker context use "$PREVIOUS_CONTEXT" >/dev/null 2>&1
  rm -rf "$WORK"
  echo "cleanup: colima profile $PROFILE stopped and deleted; docker context $(docker context show 2>/dev/null)"
}
trap cleanup EXIT

colima start --profile "$PROFILE" --cpu 2 --memory 3 --disk 15 >/dev/null
# colima start switches the global Docker context; switch it back at once and
# address this VM through DOCKER_HOST only.
docker context use "$PREVIOUS_CONTEXT" >/dev/null
export DOCKER_HOST="unix://$HOME/.colima/$PROFILE/docker.sock"

cat > "$WORK/kickstart.json" <<JSON
{
  "variables": { "apiKey": "$API_KEY", "defaultTenantId": "$TENANT_ID" },
  "apiKeys": [{ "key": "#{apiKey}", "description": "refresh proof" }],
  "requests": [
    { "method": "PATCH", "url": "/api/tenant/#{defaultTenantId}", "body": { "tenant": {
        "jwtConfiguration": { "refreshTokenTimeToLiveInMinutes": 43200, "timeToLiveInSeconds": 3600 },
        "externalIdentifierConfiguration": { "passwordlessLoginGenerator": { "length": 6, "type": "randomDigits" } } } } },
    { "method": "POST", "url": "/api/application/$APP_ID", "body": { "application": {
        "name": "Amalgament Workspace (refresh proof)",
        "loginConfiguration": { "allowTokenRefresh": true, "requireAuthentication": true, "generateRefreshTokens": true },
        "oauthConfiguration": {
          "clientId": "$APP_ID", "clientSecret": "$CLIENT_SECRET",
          "enabledGrants": ["authorization_code", "refresh_token"],
          "authorizedRedirectURLs": ["http://localhost/mcp/oauth/callback", "http://localhost/app"],
          "authorizedURLValidationPolicy": "ExactMatch", "logoutBehavior": "AllApplications",
          "generateRefreshTokens": true, "requireClientAuthentication": false },
        "jwtConfiguration": { "enabled": true, "timeToLiveInSeconds": 3600,
          "refreshTokenTimeToLiveInMinutes": 43200, "refreshTokenExpirationPolicy": "SlidingWindow" },
        "passwordlessConfiguration": { "enabled": true } } } },
    { "method": "POST", "url": "/api/user/registration", "body": {
        "user": { "email": "$EMAIL", "password": "$USER_PASSWORD", "verified": true },
        "registration": { "applicationId": "$APP_ID" }, "skipVerification": true } }
  ]
}
JSON

docker rm -f fa-proof-app fa-proof-db >/dev/null 2>&1 || true
docker network rm fa-proof >/dev/null 2>&1 || true
docker network create fa-proof >/dev/null
docker run -d --name fa-proof-db --network fa-proof \
  -e POSTGRES_PASSWORD="$DB_PASSWORD" "$POSTGRES_IMAGE" >/dev/null
until docker exec fa-proof-db pg_isready -U postgres >/dev/null 2>&1; do sleep 2; done
docker exec fa-proof-db psql -U postgres -tAc "select version()" | head -1

docker create --name fa-proof-app --network fa-proof -p "$PORT:9011" \
  -e DATABASE_URL="jdbc:postgresql://fa-proof-db:5432/fusionauth" \
  -e DATABASE_ROOT_USERNAME=postgres -e DATABASE_ROOT_PASSWORD="$DB_PASSWORD" \
  -e DATABASE_USERNAME=fusionauth -e DATABASE_PASSWORD="$DB_PASSWORD" \
  -e FUSIONAUTH_APP_MEMORY=512M -e FUSIONAUTH_APP_RUNTIME_MODE=development \
  -e SEARCH_TYPE=database -e FUSIONAUTH_APP_KICKSTART_FILE=/usr/local/fusionauth/kickstart.json \
  "$FUSIONAUTH_IMAGE" >/dev/null
docker cp "$WORK/kickstart.json" fa-proof-app:/usr/local/fusionauth/kickstart.json
docker start fa-proof-app >/dev/null

echo "waiting for FusionAuth and its kickstart"
for _ in $(seq 1 120); do
  if curl -fsS -H "Authorization: $API_KEY" "http://localhost:$PORT/api/application/$APP_ID" >/dev/null 2>&1 \
     && curl -fsS -H "Authorization: $API_KEY" "http://localhost:$PORT/api/user?email=$EMAIL" >/dev/null 2>&1; then
    break
  fi
  sleep 5
done
curl -fsS -H "Authorization: $API_KEY" "http://localhost:$PORT/api/user?email=$EMAIL" >/dev/null \
  || { docker logs --tail 80 fa-proof-app; echo "FusionAuth did not finish its kickstart"; exit 1; }
echo "FusionAuth $(curl -fsS "http://localhost:$PORT/api/status" 2>/dev/null | head -c 200)"

cd "$REPO"
FUSIONAUTH_TEST_URL="http://localhost:$PORT" FUSIONAUTH_TEST_API_KEY="$API_KEY" \
FUSIONAUTH_TEST_APP_ID="$APP_ID" FUSIONAUTH_TEST_CLIENT_SECRET="$CLIENT_SECRET" \
FUSIONAUTH_TEST_EMAIL="$EMAIL" DOCKER_HOST= \
  cargo test -p fusionauth --test passwordless_refresh -- --ignored --nocapture --test-threads=1

#!/usr/bin/env bash
# Brings up the Amalgament workspace on its host (docs/amalgament-self-host.md,
# steps 6 to 8), from a repository checkout on the host. Run as root, with the
# instance role able to read amalgament/prod/* in Secrets Manager.
#
#   sudo ./infra/amalgament/setup-host.sh --settings /opt/amalgament/settings.json \
#     --binaries /opt/amalgament/bin --web /opt/amalgament/web [--yes]
#
# What it does, in order, stopping at the first failure:
#   1. Checks the tools, inputs and binaries.
#   2. Writes the env templates and the FusionAuth kickstart (no secrets).
#   3. Renders the env files with secret values into /run/amalgament/env
#      (tmpfs, 0700 dir, 0600 files). Values are never printed.
#   4. Refuses to continue if a secret the workspace cannot run without still
#      holds a placeholder, or if a secret that verifies signatures holds a
#      known word or a short value. Puts the instance metadata guard in place
#      (imds-guard.sh, the amalgament-imds-guard unit, its 5-minute check
#      timer that alerts and re-applies on drift, and the compose
#      network's fixed subnet). A change to the guard or the network prints
#      the live and wanted state and is made only with --yes; a network
#      change restarts the whole stack once. Starts the host postgres
#      service and runs its init
#      script (roles, databases, passwords; in both database modes). Refuses
#      to continue if macrodb (Neon or the host, by settings database.mode)
#      has migrations this checkout has that the database has not applied
#      (they are applied separately, with the owner's go).
#   5. Validates the compose file and the Caddyfile, creates the Kafka topics
#      and the OpenSearch search indices, then starts the stack and
#      waits for every service's health check, then checks that the edge
#      cannot reach the instance metadata and authentication-service can.
#   6. Installs the hourly Postgres backup timer, its failure alert and an
#      hourly freshness check, enabled in host database mode only
#      (docs/amalgament-host-postgres.md).
#   7. Installs the 5-minute disk, log and console 5xx alert timers (monitor/host-alerts.sh;
#      docs/amalgament-self-host.md, Monitoring).
#
# Re-running is safe: generated files are rewritten, compose converges, and
# FusionAuth ignores the kickstart once its database is initialised.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
SETTINGS="" BIN="" WEB="" YES=0
ENV_TEMPLATES=/opt/amalgament/env
ENV_RENDERED=/run/amalgament/env
KICKSTART_DIR=/opt/amalgament/kickstart
PG_WORK=/var/lib/amalgament/pg-work
while [ $# -gt 0 ]; do
  case "$1" in
    --settings) SETTINGS="$2"; shift 2 ;;
    --binaries) BIN="$2"; shift 2 ;;
    --web) WEB="$2"; shift 2 ;;
    --yes) YES=1; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
die() { echo "setup-host: $*" >&2; exit 1; }
say() { echo "== $*"; }

# ── 1. Preflight ────────────────────────────────────────────────────────────
say "preflight"
[ "$(id -u)" = 0 ] || die "run as root"
for tool in docker aws curl iptables; do command -v "$tool" >/dev/null || die "$tool is not installed"; done
# generate.py needs Python 3.11+ (tomllib); AL2023's python3 is 3.9.
PY=""
for c in python3.13 python3.12 python3.11 python3; do
  if command -v "$c" >/dev/null && "$c" -c 'import sys; sys.exit(sys.version_info < (3, 11))'; then PY="$c"; break; fi
done
[ -n "$PY" ] || die "Python 3.11 or newer is required (dnf install -y python3.11)"
docker compose version >/dev/null 2>&1 || die "docker compose plugin is not installed"
[ -f "$SETTINGS" ] || die "--settings file not found"
[ -d "$BIN" ] || die "--binaries dir not found"
[ -f "$WEB/index.html" ] || die "--web has no index.html"
# The binaries come from a Nix build and load their dynamic linker from
# /nix/store; the runtime closure must be installed there.
INTERP="$(python3 -c 'import sys; d=open(sys.argv[1],"rb").read(4096); i=d.find(b"/nix/store"); print(d[i:d.index(b"\0",i)].decode() if i>=0 else "")' "$BIN/authentication_service")"
[ -z "$INTERP" ] || [ -e "$INTERP" ] || die "missing Nix runtime closure: $INTERP (install the release's nix-libs.tar.gz at /)"
REGION="$("$PY" -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["region"])' "$SETTINGS")"
PREFIX="$("$PY" -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["secret_prefix"])' "$SETTINGS")"
DB_MODE="$("$PY" -I -c 'import json,sys; print((json.load(open(sys.argv[1])).get("database") or {}).get("mode", "neon"))' "$SETTINGS")"
case "$DB_MODE" in neon|host) ;; *) die "settings database.mode must be neon or host" ;; esac
# How much of the AI editing worker this host runs (settings `ai_editing`,
# default off). generate.py renders the same value into the service env files.
AI_EDITING="$("$PY" -I -c 'import json,sys; print(json.load(open(sys.argv[1])).get("ai_editing", "off"))' "$SETTINGS")"
case "$AI_EDITING" in
  off|mechanical) ;;
  # The worker's model routes spend provider keys with no credit check (see
  # compose.yml); a host never runs them.
  full) die "settings ai_editing must not be full: the worker's model routes spend provider keys with no credit check" ;;
  *) die "settings ai_editing must be off or mechanical" ;;
esac
# The sandbox egress site (settings `egress_host`, default off;
# docs/amalgament-sandbox-egress.md). Off, nothing below changes. On,
# compose.egress.yml moves the app and login sites onto the host's own
# address and publishes only the egress site on the egress address, which must
# already be on this host's interface (the second Elastic IP's private address).
EGRESS_VALUES="$("$PY" -I "$HERE/env/generate.py" egress --settings "$SETTINGS")" \
  || die "settings egress_host, egress_private_address or app_private_address is invalid (above)"
AMALGAMENT_EGRESS_SITE="" AMALGAMENT_EGRESS_ADDRESS="" AMALGAMENT_APP_ADDRESS=""
while IFS='=' read -r key value; do
  case "$key" in
    AMALGAMENT_EGRESS_SITE|AMALGAMENT_EGRESS_ADDRESS|AMALGAMENT_APP_ADDRESS) printf -v "$key" '%s' "$value" ;;
    "") ;;
    *) die "unexpected egress value $key" ;;
  esac
done <<<"$EGRESS_VALUES"
if [ -n "$AMALGAMENT_EGRESS_SITE" ]; then
  echo "egress site: $AMALGAMENT_EGRESS_SITE on $AMALGAMENT_EGRESS_ADDRESS (app on $AMALGAMENT_APP_ADDRESS)"
  for address in "$AMALGAMENT_APP_ADDRESS" "$AMALGAMENT_EGRESS_ADDRESS"; do
    ip -4 -o addr show | awk '{print $4}' | cut -d/ -f1 | grep -qxF "$address" \
      || die "$address is not on this host's interface (docs/amalgament-sandbox-egress.md, step 2)"
  done
  # compose.egress.yml replaces the edge's ports with `!override`.
  COMPOSE_VERSION="$(docker compose version --short | sed 's/^v//')"
  [ "$(printf '%s\n2.24.4\n' "$COMPOSE_VERSION" | sort -V | head -n1)" = 2.24.4 ] \
    || die "the egress site needs Docker Compose 2.24.4 or later (have $COMPOSE_VERSION)"
  export AMALGAMENT_EGRESS_SITE AMALGAMENT_EGRESS_ADDRESS AMALGAMENT_APP_ADDRESS
else
  echo "egress site: off"
fi
SETTINGS="$(cd "$(dirname "$SETTINGS")" && pwd)/$(basename "$SETTINGS")"
echo "database mode: $DB_MODE"
aws --region "$REGION" sts get-caller-identity >/dev/null || die "no AWS credentials (instance role?)"

# Every binary compose mounts must exist, and authentication_service must be
# the production build: the local-stack build answers passwordless codes in
# its responses.
for svc in $(grep -oE '/app/out/[a-z_]+' "$HERE/compose.yml" | sort -u | sed 's#/app/out/##'); do
  [ -x "$BIN/$svc" ] || die "missing binary $BIN/$svc"
done
if grep -aq return_passwordless_code "$BIN/authentication_service"; then
  die "authentication_service is the local-stack build; use .#deploy-service-binaries-authentication-service"
fi

# ── 2. Templates and kickstart ──────────────────────────────────────────────
say "env templates and kickstart"
install -d -m 0700 "$ENV_TEMPLATES"
# FusionAuth runs as a non-root user and must read the kickstart, which holds
# only #{ENV.*} references, no secret values.
install -d -m 0755 "$KICKSTART_DIR"
"$PY" -I "$HERE/env/generate.py" generate --settings "$SETTINGS" --out "$ENV_TEMPLATES"
"$PY" -I "$HERE/env/kickstart.py" --settings "$SETTINGS" --out "$KICKSTART_DIR/kickstart.json"
chmod 0644 "$KICKSTART_DIR/kickstart.json"

# ── 3. Render ───────────────────────────────────────────────────────────────
say "render env (secret values stay in $ENV_RENDERED)"
mountpoint -q /run || die "/run is not a tmpfs mount"
"$PY" -I "$HERE/env/generate.py" render --in "$ENV_TEMPLATES" --out "$ENV_RENDERED" --region "$REGION"

# Every switch settings turn on must be in what was rendered: a switch set
# only by hand on the host is lost at the next install, so the install stops
# here instead of starting services without it. Names only, no values.
say "settings switches are in the rendered env"
"$PY" -I "$HERE/env/generate.py" check-switches --settings "$SETTINGS" --in "$ENV_RENDERED" \
  || die "a switch settings ask for is missing from the rendered env (names above)"

# ── 4. Secrets the workspace cannot run without ─────────────────────────────
# The model router needs these two; the bridge key signs users in from the
# platform. No Google key: Gemini is not used here. Compared on the host, never printed.
say "required secrets are set"
"$PY" -I - "$ENV_RENDERED" <<'PY' || die "required secrets missing or placeholders (names above); set them in Secrets Manager and re-run"
import pathlib, sys
need = {"ANTHROPIC_API_KEY", "OPENAI_API_KEY", "AMALGAMENT_BRIDGE_KEY"}
seen = {}
for path in pathlib.Path(sys.argv[1]).glob("*.env"):
    for line in path.read_text().splitlines():
        key, sep, value = line.partition("=")
        if sep and key in need:
            seen.setdefault(key, set()).add(value.strip().strip("'\"") not in ("", "disabled", "TODO"))
bad = sorted(k for k in need if not all(seen.get(k, {False})))
for k in bad:
    print(f"  not set: {k}", file=sys.stderr)
sys.exit(1 if bad else 0)
PY

# Secrets that verify signatures (secrets.json `"placeholder": "random"`, today
# the Stripe webhook secret) must not hold a known word: anyone could then
# sign an event. The services fetch these by name, so the rendered files hold
# only the name; the values are read here with the instance role, compared in
# Python and never printed.
say "signature secrets are random"
"$PY" -I "$HERE/env/generate.py" check-random --settings "$SETTINGS" \
  || die "a secret that must be random is missing, a placeholder or shorter than 24 characters (names above); store random bytes in Secrets Manager and re-run"

export AMALGAMENT_ENV_DIR="$ENV_RENDERED" AMALGAMENT_BINARIES_DIR="$BIN" \
  AMALGAMENT_WEB_DIR="$WEB" AMALGAMENT_KICKSTART_DIR="$KICKSTART_DIR" AMALGAMENT_PG_WORK_DIR="$PG_WORK"
# The ai-editing profile runs the AI editing worker. Its model routes spend
# provider keys with no credit check (see compose.yml), so a host starts it
# only in the mechanical state, where those routes are refused and its env
# file holds no provider key. The profile and the setting must agree: the
# AI is offered the worker's tools exactly when the worker runs.
case ",${COMPOSE_PROFILES:-}," in
  *,\**) die "COMPOSE_PROFILES must not enable ai-editing" ;;
  *,ai-editing,*)
    [ "$AI_EDITING" = mechanical ] \
      || die "COMPOSE_PROFILES must not enable ai-editing unless settings ai_editing is mechanical" ;;
  *)
    [ "$AI_EDITING" = off ] \
      || die "settings ai_editing is $AI_EDITING but COMPOSE_PROFILES does not include ai-editing" ;;
esac
if [ "$AI_EDITING" = mechanical ]; then
  # What the worker is started with, checked on the rendered file: the model
  # routes off, and no provider key at all. Values are never printed.
  WORKER_ENV="$ENV_RENDERED/ai_editing_worker.env"
  grep -qx 'AI_EDITING_LLM_ROUTES=off' "$WORKER_ENV" \
    || die "ai_editing_worker.env does not turn the model routes off"
  ! grep -q 'API_KEY' "$WORKER_ENV" \
    || die "ai_editing_worker.env holds a provider key in the mechanical state"
fi
COMPOSE=(docker compose -f "$HERE/compose.yml")
[ -z "$AMALGAMENT_EGRESS_SITE" ] || COMPOSE+=(-f "$HERE/compose.egress.yml")

# An install swaps /opt/amalgament/{bin,src,web}, but `up -d` leaves a
# container whose config did not change running with its bind mounts on the
# old (renamed or removed) files. A swap gives each folder a new inode, so
# their inodes name the install; every service with a bind mount from the
# install tree carries it as a label (compose.yml), and a new install changes
# the label, so compose recreates exactly those containers. kafka, opensearch
# and redis have only named volumes and no label, so they are never touched.
AMALGAMENT_INSTALL_ID="$(stat -L -c %i "$BIN" "$WEB" "$REPO" | paste -sd- -)"
export AMALGAMENT_INSTALL_ID
bind_mounts() { # prints "service source target" for each install-tree bind
  "${COMPOSE[@]}" config --format json | "$PY" -I -c '
import json, sys
prefixes = tuple(p.rstrip("/") + "/" for p in sys.argv[1:] if p)
for name, svc in sorted(json.load(sys.stdin).get("services", {}).items()):
    for vol in svc.get("volumes") or []:
        src = vol.get("source", "")
        if vol.get("type") == "bind" and src.startswith(prefixes):
            print(name, src, vol["target"])
' /opt/amalgament "$REPO" "$BIN" "$WEB"
}
unlabelled_binds() { # services with an install-tree bind but no current label
  "${COMPOSE[@]}" config --format json | "$PY" -I -c '
import json, sys
services = json.load(sys.stdin).get("services", {})
for name in sys.argv[2:]:
    labels = services.get(name, {}).get("labels") or {}
    if labels.get("amalgament.install-tree") != sys.argv[1]:
        print(name)
' "$AMALGAMENT_INSTALL_ID" $(bind_mounts | awk '{print $1}' | sort -u)
}
UNLABELLED="$(unlabelled_binds)"
[ -z "$UNLABELLED" ] || die "services mount the install tree without the amalgament.install-tree label: $(echo $UNLABELLED)"

wait_healthy() { # SERVICE
  for _ in $(seq 1 60); do
    [ "$(docker inspect -f '{{.State.Health.Status}}' "$("${COMPOSE[@]}" ps -q "$1")" 2>/dev/null)" = healthy ] && return 0
    sleep 5
  done
  die "$1 is not healthy after 5 minutes"
}

# ── Instance metadata guard ─────────────────────────────────────────────────
# The hop limit stays 2 so the Rust services on the bridge network reach the
# instance role; imds-guard.sh lets only their fixed addresses through
# (compose.yml networks.internal). See docs/amalgament-self-host.md,
# "Instance role and metadata".
say "instance metadata guard"
NET=amalgament_internal
WANT_NET="10.250.0.0/24 amg-internal"
LIVE_NET="$(docker network inspect "$NET" --format '{{range .IPAM.Config}}{{.Subnet}}{{end}} {{index .Options "com.docker.network.bridge.name"}}' 2>/dev/null || true)"
GUARD_OK=1; "$HERE/imds-guard.sh" check || GUARD_OK=0
NET_OK=1; [ -z "$LIVE_NET" ] || [ "$LIVE_NET" = "$WANT_NET" ] || NET_OK=0
if [ "$GUARD_OK" = 0 ] || [ "$NET_OK" = 0 ]; then
  if [ "$GUARD_OK" = 0 ]; then
    echo "metadata guard rules, live:"; "$HERE/imds-guard.sh" show | sed 's/^/  /'
    echo "wanted:"; "$HERE/imds-guard.sh" plan | sed 's/^/  /'
  fi
  if [ "$NET_OK" = 0 ]; then
    echo "network $NET is '$LIVE_NET'; wanted '$WANT_NET'."
    echo "Recreating it stops every container (docker compose down, volumes kept); they start again below."
  fi
  [ "$YES" = 1 ] || die "metadata guard needs changes (above); re-run with --yes after reading them"
fi
install -m 0755 "$HERE/imds-guard.sh" /usr/local/sbin/amalgament-imds-guard
# Before Docker, so containers that restart at boot never see an open
# metadata address. RequiredBy: if the guard cannot be applied, Docker does
# not start (fail closed).
cat >/etc/systemd/system/amalgament-imds-guard.service <<UNIT
[Unit]
Description=Amalgament: instance metadata only for the services that call AWS
Before=docker.service

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/local/sbin/amalgament-imds-guard apply

[Install]
RequiredBy=docker.service
WantedBy=multi-user.target
UNIT
# Every 5 minutes: on drift, log an error, alert (settings
# database.alert_topic_arn, fixed text) and re-apply. The unit then shows
# failed until the next good check.
ALERT_TOPIC="$("$PY" -I -c 'import json,sys; print((json.load(open(sys.argv[1])).get("database") or {}).get("alert_topic_arn") or "")' "$SETTINGS")"
cat >/etc/systemd/system/amalgament-imds-guard-check.service <<UNIT
[Unit]
Description=Amalgament: alert and repair if the instance metadata guard is missing
After=docker.service

[Service]
Type=oneshot
ExecStart=/usr/local/sbin/amalgament-imds-guard watch${ALERT_TOPIC:+ --topic $ALERT_TOPIC} --region $REGION
UNIT
cat >/etc/systemd/system/amalgament-imds-guard-check.timer <<UNIT
[Unit]
Description=Check the Amalgament instance metadata guard every 5 minutes

[Timer]
OnBootSec=2min
OnUnitActiveSec=5min

[Install]
WantedBy=timers.target
UNIT
systemctl daemon-reload
systemctl enable amalgament-imds-guard.service >/dev/null 2>&1
/usr/local/sbin/amalgament-imds-guard apply
systemctl enable --now amalgament-imds-guard-check.timer >/dev/null 2>&1
if [ "$NET_OK" = 0 ]; then
  # Never -v: volumes hold the databases.
  "${COMPOSE[@]}" down --remove-orphans
fi

# The host postgres service runs in both database modes, so its roles exist
# before the cutover restores into it. init.sh is idempotent and resets the
# role passwords from postgres.env (Secrets Manager).
say "host postgres: start and init"
install -d -m 0700 "$PG_WORK"
# A new install's label recreates postgres, so init.sh is today's file.
"${COMPOSE[@]}" up -d postgres
wait_healthy postgres
"${COMPOSE[@]}" exec -T postgres /amalgament/init.sh

# Every migration in this checkout must be applied.
say "macrodb migrations applied ($DB_MODE)"
WANT="$(ls "$REPO/crates/macro_db_client/migrations" | grep -oE '^[0-9]{14}' | sort -u)"
[ -n "$WANT" ] || die "no migrations found in the checkout"
if [ "$DB_MODE" = host ]; then
  # Over the container's local socket as the superuser: no URL or password.
  APPLIED="$("${COMPOSE[@]}" exec -T postgres psql -X -At -U postgres -d macrodb \
    -c "select version from _sqlx_migrations where success order by version")" \
    || die "could not read applied migrations from the host macrodb (restored yet? see docs/amalgament-host-postgres.md)"
else
# The URL reaches psql through an env file, never argv.
# The first env file that carries it. No `| head`: under pipefail its early
# exit fails grep with SIGPIPE and kills the script.
URL_ENV=""
for candidate in "$ENV_RENDERED/authentication-service.env" "$ENV_RENDERED"/*.env; do
  if grep -q '^DATABASE_URL=' "$candidate" 2>/dev/null; then URL_ENV="$candidate"; break; fi
done
[ -n "$URL_ENV" ] || die "no rendered env file carries DATABASE_URL"
# Rendered values are in compose's quoted form; docker's --env-file reads
# values literally, so unquote first.
APPLIED="$("$PY" -I -c 'import sys; sys.path.insert(0, sys.argv[2]); from generate import unquote
for line in open(sys.argv[1]):
    k, _, v = line.rstrip("\n").partition("=")
    if k == "DATABASE_URL": print("PGURL=" + unquote(v))' "$URL_ENV" "$HERE/env" \
  | docker run --rm -i --env-file /dev/stdin postgres:16-alpine \
      sh -c 'psql "$PGURL" -Atc "select version from _sqlx_migrations where success order by version"')" \
  || die "could not read applied migrations from macrodb"
fi
# Every migration in the checkout must be applied, not just the newest:
# branches merge out of order, so an older migration can still be missing.
MISSING="$(comm -23 <(printf '%s\n' "$WANT") <(printf '%s\n' "$APPLIED" | sort -u))"
[ -z "$MISSING" ] || die "macrodb is missing migrations: $(echo $MISSING); apply migrations first"

# ── 5. Validate and start ───────────────────────────────────────────────────
say "validate compose and Caddyfile"
"${COMPOSE[@]}" config --quiet
EGRESS_MOUNT=()
[ -z "$AMALGAMENT_EGRESS_SITE" ] || EGRESS_MOUNT=(-v "$HERE/egress.Caddyfile:/etc/caddy/sites/egress.Caddyfile:ro"
  -e AMALGAMENT_EGRESS_SITE="$AMALGAMENT_EGRESS_SITE")
docker run --rm -v "$HERE/Caddyfile:/etc/caddy/Caddyfile:ro" --env-file "$ENV_RENDERED/edge.env" \
  -e AMALGAMENT_SITE="${AMALGAMENT_SITE:-console.amalgament.com}" "${EGRESS_MOUNT[@]}" \
  caddy:2.10-alpine caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile >/dev/null

say "kafka topics"
# Consumers assign partitions directly, which does not auto-create a topic, so
# every topic in the repository's generated list exists before services start.
"${COMPOSE[@]}" up -d kafka
wait_healthy kafka
"$PY" -I -c 'import json,sys; print("\n".join(json.load(open(sys.argv[1]))))' "$REPO/.github/kafka-cluster-topics.json" \
  | while read -r topic; do
      "${COMPOSE[@]}" exec -T kafka /opt/kafka/bin/kafka-topics.sh --bootstrap-server localhost:29092 \
        --create --if-not-exists --topic "$topic" --partitions 3 --replication-factor 1 >/dev/null </dev/null
    done
echo "topics: $("${COMPOSE[@]}" exec -T kafka /opt/kafka/bin/kafka-topics.sh --bootstrap-server localhost:29092 --list | grep -c '^macro\.')"

say "search indices"
# Nothing else creates them. Without this the first indexing write
# auto-creates each index with dynamic mappings and no join field, and every
# NameSearch/ContentSearch then fails ("unable to search"). The repository's
# create_indices.ts is idempotent and never deletes: an index already living
# under an alias name is reported with the reindex step to run, not replaced.
# OpenSearch runs with its security plugin off on the stores network, so the
# credentials the script requires are placeholders.
"${COMPOSE[@]}" up -d opensearch
wait_healthy opensearch
HELPERS="$REPO/infra/stacks/opensearch/helpers"
docker run --rm -v "$HELPERS:/work" -w /work oven/bun:1.3.5 bun install --frozen-lockfile >/dev/null
docker run --rm --network amalgament_stores -v "$HELPERS:/work" -w /work \
  -e ENVIRONMENT=amalgament -e DRY_RUN=false -e OPENSEARCH_URL=http://opensearch:9200 \
  -e OPENSEARCH_USERNAME=unused -e OPENSEARCH_PASSWORD=unused \
  oven/bun:1.3.5 bun run scripts/create_indices.ts

say "start"
"${COMPOSE[@]}" up -d --build --remove-orphans

say "wait for health (up to 10 minutes)"
deadline=$(( $(date +%s) + 600 ))
# Every service the compose file runs counts: one with no container, or one
# created, exited or restarting (`ps -a`), is not healthy.
EXPECTED="$("${COMPOSE[@]}" config --services | sort -u)"
while :; do
  STATES="$("${COMPOSE[@]}" ps -a --format '{{.Service}} {{.State}} {{.Health}}')"
  unhealthy="$( { printf '%s\n' "$STATES" \
      | awk 'NF && ($2 != "running" || ($3 != "" && $3 != "healthy")) {print $1}'
    comm -23 <(printf '%s\n' "$EXPECTED") <(printf '%s\n' "$STATES" | awk 'NF {print $1}' | sort -u)
  } | sort -u)"
  [ -z "$unhealthy" ] && break
  [ "$(date +%s)" -lt "$deadline" ] || { echo "not healthy: $(echo $unhealthy)" >&2; "${COMPOSE[@]}" ps -a >&2; exit 1; }
  sleep 10
done
# A service with no healthcheck that crashes on start is "running" for a
# moment between restarts and can pass the loop above. Require that no
# container restarts during a quiet minute.
restarts() { for c in $("${COMPOSE[@]}" ps -aq); do docker inspect -f '{{.Name}} {{.RestartCount}}' "$c"; done | sort; }
before="$(restarts)"; sleep 60; after="$(restarts)"
if [ "$before" != "$after" ]; then
  echo "restarting during the settle minute:" >&2
  diff <(printf '%s\n' "$before") <(printf '%s\n' "$after") | sed -n 's/^> //p' >&2
  "${COMPOSE[@]}" ps -a >&2
  exit 1
fi
say "all services healthy"
"${COMPOSE[@]}" ps --format '{{.Service}}\t{{.State}}\t{{.Health}}'

if [ "$AI_EDITING" = mechanical ]; then
  say "AI editing worker refuses its model routes"
  # Asked inside the worker's own container: both model routes must answer
  # the fixed refusal (services/ai-editing-worker/src/llm-routes.ts). This
  # also proves the worker is serving, which the checks above cannot (it has
  # no healthcheck), before the AI is left offering its tools.
  "${COMPOSE[@]}" exec -T ai_editing_worker node -e '
const refused = async (path, body) => {
  const response = await fetch("http://127.0.0.1:8933" + path, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  const answer = await response.json().catch(() => ({}));
  if (response.status !== 403 || answer.code !== "llm_routes_off")
    throw new Error(path + " answered HTTP " + response.status);
};
const token = ["h", btoa(JSON.stringify({ access_level: "edit" })), "s"].join(".");
(async () => {
  let last;
  for (let attempt = 0; attempt < 30; attempt++) {
    try {
      await refused("/edit", {});
      await refused("/canvas", {
        documentId: "00000000-0000-4000-8000-000000000000",
        documentToken: token,
        request: { action: "edit", instructions: "check" },
      });
      return;
    } catch (error) {
      last = error;
      await new Promise((resolve) => setTimeout(resolve, 5000));
    }
  }
  throw last;
})().catch((error) => { console.error(String(error)); process.exit(1); });
' || die "the AI editing worker is not serving, or did not refuse a model route"
  echo "POST /edit and the canvas edit action answer the fixed refusal"
fi

say "instance metadata reachable only where intended"
# Every container holding an address in the allowed range must be a service
# compose pins there (ip_range keeps dynamic addresses out of it).
"$PY" -I - "$NET" <<'PY' || die "a container outside the pinned services holds an allowed metadata address"
import ipaddress, json, subprocess, sys
allow = ipaddress.ip_network("10.250.0.0/27")
def inspect(*args):
    return json.loads(subprocess.run(["docker", *args], capture_output=True, text=True, check=True).stdout)[0]
bad = []
for cid, c in (inspect("network", "inspect", sys.argv[1]).get("Containers") or {}).items():
    ip = ipaddress.ip_interface(c["IPv4Address"]).ip
    if ip not in allow:
        continue
    nets = (inspect("inspect", cid).get("NetworkSettings") or {}).get("Networks") or {}
    pinned = (nets.get(sys.argv[1]) or {}).get("IPAMConfig") or {}
    if pinned.get("IPv4Address") != str(ip):
        bad.append(f"{c['Name']} {ip}")
for b in bad:
    print(f"  not pinned: {b}", file=sys.stderr)
sys.exit(1 if bad else 0)
PY
# The edge faces the internet and must not reach the metadata address.
rc=0; "${COMPOSE[@]}" exec -T edge wget -q -T 3 -O /dev/null http://169.254.169.254/latest/meta-data/ 2>/dev/null || rc=$?
case "$rc" in
  0) die "the edge reached the instance metadata; the guard is not working" ;;
  126|127) die "could not run wget in the edge container to test the guard" ;;
esac
# image_proxy_service fetches user-supplied URLs and must not reach it either.
code="$("${COMPOSE[@]}" exec -T image_proxy_service curl -s -o /dev/null -w '%{http_code}' -m 3 -X PUT \
  -H 'X-aws-ec2-metadata-token-ttl-seconds: 60' http://169.254.169.254/latest/api/token || true)"
[ "$code" != 200 ] || die "image_proxy_service reached the instance metadata; the guard is not working"
# A service that calls AWS must still get an IMDSv2 token (not printed).
code="$("${COMPOSE[@]}" exec -T authentication-service curl -s -o /dev/null -w '%{http_code}' -m 3 -X PUT \
  -H 'X-aws-ec2-metadata-token-ttl-seconds: 60' http://169.254.169.254/latest/api/token || true)"
[ "$code" = 200 ] || die "authentication-service cannot reach the instance metadata (HTTP $code)"
echo "edge and image_proxy_service blocked; authentication-service reaches the instance role"

# ── 6. Postgres backups ─────────────────────────────────────────────────────
# backup.sh dumps macrodb and fusionauth to settings database.backup_bucket
# every hour; a failed run publishes to database.alert_topic_arn, and an
# hourly check alerts when the last good backup is over two hours old. Enabled only
# in host mode; in neon mode the timers are stopped.
say "postgres backup timers"
cat >/etc/systemd/system/amalgament-pg-backup.service <<UNIT
[Unit]
Description=Amalgament host Postgres backup to S3
Requires=docker.service
After=docker.service
OnFailure=amalgament-pg-backup-alert.service

[Service]
Type=oneshot
Environment=AMALGAMENT_PG_WORK_DIR=$PG_WORK
ExecStart=$HERE/postgres/backup.sh --settings $SETTINGS
UNIT
cat >/etc/systemd/system/amalgament-pg-backup.timer <<UNIT
[Unit]
Description=Hourly Amalgament host Postgres backup

[Timer]
OnCalendar=hourly
RandomizedDelaySec=5m
Persistent=true

[Install]
WantedBy=timers.target
UNIT
cat >/etc/systemd/system/amalgament-pg-backup-alert.service <<UNIT
[Unit]
Description=Alert: Amalgament host Postgres backup failed

[Service]
Type=oneshot
Environment=AMALGAMENT_PG_WORK_DIR=$PG_WORK
ExecStart=$HERE/postgres/backup.sh --settings $SETTINGS --alert failed
UNIT
cat >/etc/systemd/system/amalgament-pg-backup-check.service <<UNIT
[Unit]
Description=Alert when the last good Amalgament Postgres backup is over two hours old

[Service]
Type=oneshot
Environment=AMALGAMENT_PG_WORK_DIR=$PG_WORK
ExecStart=$HERE/postgres/backup.sh --settings $SETTINGS --check-fresh 7200
UNIT
cat >/etc/systemd/system/amalgament-pg-backup-check.timer <<UNIT
[Unit]
Description=Hourly check that Amalgament Postgres backups are recent

[Timer]
OnCalendar=*-*-* *:30:00 UTC
Persistent=true

[Install]
WantedBy=timers.target
UNIT
systemctl daemon-reload
if [ "$DB_MODE" = host ]; then
  systemctl enable --now amalgament-pg-backup.timer amalgament-pg-backup-check.timer
  systemctl list-timers 'amalgament-pg-backup*' --no-pager --no-legend || true
else
  systemctl disable --now amalgament-pg-backup.timer amalgament-pg-backup-check.timer 2>/dev/null || true
  echo "backup timers off (database mode neon)"
fi

# ── 7. Host alerts ──────────────────────────────────────────────────────────
# Every 5 minutes, in both database modes: root disk over 80% (once, until
# back under 75%), and allow-listed money and ops alert names in the logs of
# the services that emit them, and console server errors (5xx) in the edge
# proxy's access log per route group. Fixed text to
# database.alert_topic_arn; no log content is sent (monitor/host-alerts.sh).
say "host alert timers"
for check in disk logs http5xx; do
  case "$check" in
    disk) what="the root disk is over 80% full" ;;
    logs) what="the services log a money or ops alert" ;;
    http5xx) what="the console answers with server errors" ;;
  esac
  cat >/etc/systemd/system/amalgament-alert-$check.service <<UNIT
[Unit]
Description=Amalgament: alert when $what
After=docker.service

[Service]
Type=oneshot
ExecStart=$HERE/monitor/host-alerts.sh $check${ALERT_TOPIC:+ --topic $ALERT_TOPIC} --region $REGION
UNIT
  cat >/etc/systemd/system/amalgament-alert-$check.timer <<UNIT
[Unit]
Description=Check every 5 minutes whether $what

[Timer]
OnBootSec=5min
OnUnitActiveSec=5min

[Install]
WantedBy=timers.target
UNIT
done
systemctl daemon-reload
systemctl enable --now amalgament-alert-disk.timer amalgament-alert-logs.timer amalgament-alert-http5xx.timer >/dev/null 2>&1
systemctl list-timers 'amalgament-alert-*' --no-pager --no-legend || true
[ -n "$ALERT_TOPIC" ] || echo "WARNING: settings database.alert_topic_arn is not set; host alerts only log"

# Every 10 minutes, when inference goes through Vercel AI Gateway (settings
# anthropic_via "vercel"): the gateway's credit balance as CloudWatch metric
# Amalgament/AIGateway CreditBalance, and an alert under $10 or when it cannot
# be read 30 minutes running (monitor/gateway-credits.sh). At $0 every AI
# call fails. The instance role needs cloudwatch:PutMetricData for that
# namespace (provision-host.sh, GatewayBalanceMetric).
VIA_GATEWAY="$("$PY" -I -c 'import json,sys; print(json.load(open(sys.argv[1])).get("anthropic_via") or "")' "$SETTINGS")"
if [ "$VIA_GATEWAY" = vercel ]; then
  cat >/etc/systemd/system/amalgament-alert-gateway.service <<UNIT
[Unit]
Description=Amalgament: record the AI Gateway balance and alert when it is low
After=network-online.target

[Service]
Type=oneshot
ExecStart=$HERE/monitor/gateway-credits.sh${ALERT_TOPIC:+ --topic $ALERT_TOPIC} --region $REGION
UNIT
  cat >/etc/systemd/system/amalgament-alert-gateway.timer <<UNIT
[Unit]
Description=Check the AI Gateway balance every 10 minutes

[Timer]
OnBootSec=2min
OnUnitActiveSec=10min

[Install]
WantedBy=timers.target
UNIT
  systemctl daemon-reload
  systemctl enable --now amalgament-alert-gateway.timer >/dev/null 2>&1
  systemctl list-timers amalgament-alert-gateway.timer --no-pager --no-legend || true
else
  systemctl disable --now amalgament-alert-gateway.timer 2>/dev/null || true
  echo "AI Gateway balance timer off (inference not through the gateway)"
fi

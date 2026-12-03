# The opencode runner: one opencode process per conversation behind the ACP
# sidecar, with nothing else in the image. Built from the folder `stage.sh`
# assembles (the sidecar source, this folder, and the Code Mode tool text the
# spike's fake egress serves).
#
# opencode is pinned by version and by the npm tarball's sha1 (npm publishes
# no sha256 for it); a bump changes both ARGs together.

FROM rust:1.94-slim-bookworm AS sidecar
WORKDIR /src
COPY sidecar /src
# The sidecar's own tests run here, so a broken spawn line never ships. The
# step fails on the test run's exit code, never tail's.
RUN cargo test --release --locked > /tmp/test.log 2>&1; status=$?; tail -40 /tmp/test.log; \
    [ "$status" -eq 0 ] && cargo build --release --locked

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl git python3 \
 && rm -rf /var/lib/apt/lists/*
ARG OPENCODE_VERSION=2.3.2
ARG OPENCODE_SHA1=1a56c24de9c15e4f02a872e51ea96b23e7271f3f
RUN curl -fsSL -o /tmp/oc.tgz \
      "https://registry.npmjs.org/@opencode/cli-linux-x64/-/cli-linux-x64-${OPENCODE_VERSION}.tgz" \
 && echo "${OPENCODE_SHA1}  /tmp/oc.tgz" | sha1sum -c - \
 && tar -xzf /tmp/oc.tgz -C /tmp \
 && install -m 755 /tmp/package/bin/opencode /usr/local/bin/opencode \
 && rm -rf /tmp/oc.tgz /tmp/package \
 && opencode --version | grep -qx "opencode v${OPENCODE_VERSION}"
COPY --from=sidecar /src/target/release/acp-sidecar /usr/local/bin/acp-sidecar
COPY runner/ /etc/amalgament-runner/
COPY toolset/ /opt/spike/repo/crates/agent_code_mode/src/inbound/toolset/
RUN chmod 755 /etc/amalgament-runner/runner-entry.sh /etc/amalgament-runner/opencode-session.sh \
 && useradd --create-home --uid 1000 runner \
 && mkdir -p /workspace && chown runner:runner /workspace
# The sidecar spawns `opencode-session.sh acp` (2.x has no --cwd) in
# /workspace, once per connection; the wrapper reads the session file.
ENV ACP_HARNESS=/etc/amalgament-runner/opencode-session.sh \
    ACP_HARNESS_ARGS=acp \
    ACP_WORKSPACE=/workspace \
    ACP_PORT=8700 \
    OPENCODE_CONFIG=/etc/amalgament-runner/opencode.runner.json \
    OPENCODE_RUNNER_DIR=/etc/amalgament-runner \
    OPENCODE_DISABLE_AUTOUPDATE=1 \
    OPENCODE_DISABLE_MODELS_FETCH=1 \
    OPENCODE_DISABLE_CLAUDE_CODE=1 \
    OPENCODE_DISABLE_PROJECT_CONFIG=1 \
    XDG_DATA_HOME=/workspace/.runner/share \
    XDG_STATE_HOME=/workspace/.runner/state
WORKDIR /workspace
CMD ["/etc/amalgament-runner/runner-entry.sh"]

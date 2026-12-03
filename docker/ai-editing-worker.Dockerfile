FROM node:22-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
	&& rm -rf /var/lib/apt/lists/*
RUN npm install -g bun

ENV SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt

WORKDIR /app/services/ai-editing-worker
EXPOSE 8933

# AI_EDITING_LLM_ROUTES decides whether the two model routes (POST /edit and
# the canvas `edit` action) are served. Only `on` serves them; unset is off.
# Off, no provider key is written to .dev.vars and the worker reads none, so
# the container starts with no key in its environment and serves the
# mechanical routes only (services/ai-editing-worker/src/llm-routes.ts).
# SYNC_WS_BASE is the sync service the worker joins documents on; unset, it
# is the local stack's container.
CMD ["sh", "-c", "\
  bun scripts/generate-sandbox.ts && \
  if [ \"${AI_EDITING_LLM_ROUTES:-off}\" = on ]; then \
    printf 'OPENAI_API_KEY=%s\\nANTHROPIC_API_KEY=%s\\nCEREBRAS_API_KEY=%s\\n' \
      \"${OPENAI_API_KEY}\" \
      \"${ANTHROPIC_API_KEY}\" \
      \"${CEREBRAS_API_KEY}\" \
      > .dev.vars; \
  else \
    : > .dev.vars; \
  fi && \
  npx wrangler dev \
    --env local \
    --ip 0.0.0.0 \
    --var SYNC_WS_BASE:${SYNC_WS_BASE:-ws://sync-service:8787} \
    --var AI_EDITING_LLM_ROUTES:${AI_EDITING_LLM_ROUTES:-off}\
"]

# The app test runner (services/app-test-runner): headless Chromium that runs
# one TestApp run at a time for the harness. It holds no secrets and reaches
# only the harness (infra/amalgament/compose.yml, network app_tests).

# Bundle the driver with the web app's own frame-building code
# (apps/web/src/features/block-app/core), so a test renders an app exactly as
# the workspace does. Dependencies sit at /app, where both resolve them.
FROM oven/bun:1.3.8 AS build
WORKDIR /app
COPY services/app-test-runner/package.json services/app-test-runner/bun.lock ./
RUN bun install --frozen-lockfile
COPY apps/web/src/features/block-app/core/srcdoc.ts \
     apps/web/src/features/block-app/core/protocol.ts \
     apps/web/src/features/block-app/core/sha256.ts \
     apps/web/src/features/block-app/core/
COPY services/app-test-runner/src services/app-test-runner/src
RUN bun build services/app-test-runner/src/driver.ts --target=node \
      --outfile dist/driver.js --external playwright-core --external ws \
  && bun install --frozen-lockfile --production

FROM node:22-slim
WORKDIR /app
COPY --from=build /app/node_modules ./node_modules
COPY --from=build /app/dist/driver.js ./driver.js
# Only Chromium's headless shell and the libraries it needs.
ENV PLAYWRIGHT_BROWSERS_PATH=/ms-playwright
RUN node node_modules/playwright-core/cli.js install --with-deps --only-shell chromium \
  && rm -rf /var/lib/apt/lists/* \
  && chmod -R a+rX /ms-playwright
# The socket directory: a new app_test_socket volume takes this owner, so the
# runner (not root) can listen there on a read-only root filesystem.
RUN mkdir -p /run/app-tests && chown node:node /run/app-tests
USER node
ENV APP_TEST_SOCKET=/run/app-tests/runner.sock
CMD ["node", "/app/driver.js"]

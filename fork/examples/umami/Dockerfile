# Umami 3.5.1 as someone who works on it has it: all packages, a filled database, and the development server's cache.
FROM node:22-slim AS node
FROM ubuntu:24.04
COPY --from=node /usr/local /usr/local
COPY given /given
ENV NODE_EXTRA_CA_CERTS=/given/ca.crt NEXT_TELEMETRY_DISABLED=1 DISABLE_TELEMETRY=1 CI=1 SKIP_BUILD_GEO=1 \
    DATABASE_URL=postgresql://umami:umami@localhost:5432/umami APP_SECRET=demo
RUN if [ -e /given/ca.crt ]; then sed -i 's#http://#https://#' /etc/apt/sources.list.d/ubuntu.sources; \
      printf 'Acquire::https::CAInfo "/given/ca.crt";\nAcquire::https::Proxy "%s";\n' $HTTPS_PROXY >/etc/apt/apt.conf.d/99ca; fi; \
    apt-get update && apt-get install -y --no-install-recommends postgresql ca-certificates curl openssl libnss3 libnspr4 \
      libatk1.0-0t64 libatk-bridge2.0-0t64 libdbus-1-3 libxkbcommon0 libatspi2.0-0t64 libxcomposite1 libxdamage1 libxfixes3 \
      libxrandr2 libgbm1 libasound2t64 fonts-liberation && rm -rf /var/lib/apt/lists/*
RUN npm install -g pnpm@12.3.4
COPY src /app
WORKDIR /app
RUN printf 'strictDepBuilds: false\n' >>pnpm-workspace.yaml \
    && sed -i 's#useTypeScriptCli: true,#useTypeScriptCli: true, turbopackFileSystemCacheForDev: true, turbopackMemoryEviction: \x27full\x27,#' next.config.ts \
    && pnpm install --frozen-lockfile && rm -rf /root/.local/share/pnpm/store /root/.cache
RUN mkdir -p /pw && cd /pw && if [ -d /given/pw ]; then mv /given/pw node_modules; mv /given/ch /pw/ch; else \
    npm init -y >/dev/null && npm install playwright-core@1.66.1 && PLAYWRIGHT_BROWSERS_PATH=/pw/ch npx playwright-core install --only-shell chromium; fi
COPY prepare start page.js /umami/
RUN bash /umami/prepare

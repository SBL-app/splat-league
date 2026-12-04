# syntax=docker/dockerfile:1
# Dockerfile monorepo : une cible par livrable (--target migrate|web|bot|worker).
# Seule la cible `migrate` existe pour l'instant ; web/bot arrivent dans #33.

# ---- base : Node + pnpm (via corepack, version de `packageManager`) ----
FROM node:24-bookworm-slim@sha256:f3690d9da7fcdea20facb2f14f08cbd0f6e442164d8b4bae44f11e850597b48f AS base
ENV PNPM_HOME=/pnpm
ENV npm_config_store_dir=/pnpm/store
ENV PATH=$PNPM_HOME:$PATH
RUN corepack enable
WORKDIR /repo

# ---- deps : store pnpm rempli depuis le seul lockfile, puis install hors-ligne ----
FROM base AS deps
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
RUN --mount=type=cache,id=pnpm-store,target=/pnpm/store \
    pnpm fetch
COPY . .
RUN --mount=type=cache,id=pnpm-store,target=/pnpm/store \
    pnpm install --offline --frozen-lockfile

# ---- migrate-build : packages/db et ses dépendances, sans les applications ----
# Exception assumée : drizzle-kit (devDependency) est embarqué, donc pas de --prod.
# Le flag est passé en ligne de commande car pnpm 10 l'exige pour `deploy`.
FROM deps AS migrate-build
RUN pnpm --config.inject-workspace-packages=true deploy --filter @splat-league/db /out

# ---- migrate : applique les migrations Drizzle sur DATABASE_URL puis s'arrête ----
FROM node:24-bookworm-slim@sha256:f3690d9da7fcdea20facb2f14f08cbd0f6e442164d8b4bae44f11e850597b48f AS migrate
ARG APP_VERSION=dev
ARG APP_COMMIT=unknown
ENV APP_VERSION=$APP_VERSION \
    APP_COMMIT=$APP_COMMIT \
    NODE_ENV=production
LABEL org.opencontainers.image.version=$APP_VERSION \
      org.opencontainers.image.revision=$APP_COMMIT
WORKDIR /app/packages/db
COPY --from=migrate-build --chown=node:node /out /app/packages/db
USER node
# DATABASE_URL est fourni à l'exécution (jamais en ARG/ENV de build).
CMD ["node_modules/.bin/drizzle-kit", "migrate"]

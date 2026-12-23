# syntax=docker/dockerfile:1
# Une cible par livrable : --target migrate|web|bot|worker.

# ---- build : binaires livrés (pas splat-recette, outil de recette), requêtes sqlx vérifiées hors-ligne (.sqlx) ----
FROM docker.io/library/rust:1-slim-bookworm AS build
ENV SQLX_OFFLINE=true
WORKDIR /src
COPY . .
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-target,target=/src/target \
    cargo build --release --locked -p splat-db -p splat-web -p splat-bot -p splat-worker -p splat-legacy-import --bins \
    && mkdir /out \
    && cp target/release/migrate target/release/splat-web target/release/splat-bot target/release/splat-worker target/release/register-commands target/release/etl /out/

# ---- runtime : Debian minimale, utilisateur non root ----
FROM docker.io/library/debian:bookworm-slim AS runtime
ARG APP_VERSION=dev
ARG APP_COMMIT=unknown
ENV APP_VERSION=$APP_VERSION \
    APP_COMMIT=$APP_COMMIT
LABEL org.opencontainers.image.version=$APP_VERSION \
      org.opencontainers.image.revision=$APP_COMMIT
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 app
USER app
WORKDIR /app

# ---- migrate : applique les migrations sur DATABASE_URL puis s'arrête (étape de déploiement explicite) ----
# etl (reprise des données, ponctuel) embarqué : `docker compose run … migrate etl …` (docs/production/migrations.md).
FROM runtime AS migrate
COPY --from=build /out/migrate /out/etl /usr/local/bin/
CMD ["migrate"]

# ---- web ----
FROM runtime AS web
ENV APP_ENV=production PORT=3000
COPY --from=build /out/splat-web /usr/local/bin/splat-web
EXPOSE 3000
# La sonde est le binaire lui-même : l'image n'a ni curl ni wget.
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 CMD ["splat-web", "healthcheck"]
CMD ["splat-web"]

# ---- bot (register-commands embarqué : `docker run … register-commands`) ----
FROM runtime AS bot
COPY --from=build /out/splat-bot /out/register-commands /usr/local/bin/
CMD ["splat-bot"]

# ---- worker : import SplatNet 3 ----
FROM runtime AS worker
COPY --from=build /out/splat-worker /usr/local/bin/
CMD ["splat-worker"]

#!/usr/bin/env bash
# Smoke test des images `web` et `bot` : build des deux cibles, web contre un Postgres jetable migré,
# /healthz et / répondent 200, HEALTHCHECK `healthy`.
set -euo pipefail

cd "$(dirname "$0")/.."

suffix="$$-$RANDOM"
network="splat-smoke-net-$suffix"
pg="splat-smoke-pg-$suffix"
web="splat-smoke-web-$suffix"
img_migrate="splat-league-migrate:smoke-$suffix"
img_web="splat-league-web:smoke-$suffix"
img_bot="splat-league-bot:smoke-$suffix"
# Valeurs jetables, propres à ce test (aucun secret réel).
url="postgres://postgres:smoke@$pg:5432/postgres"

cleanup() {
  docker rm -f "$web" "$pg" >/dev/null 2>&1 || true
  docker network rm "$network" >/dev/null 2>&1 || true
  docker rmi -f "$img_migrate" "$img_web" "$img_bot" >/dev/null 2>&1 || true
}
trap cleanup EXIT

docker network create "$network" >/dev/null
docker run -d --name "$pg" --network "$network" \
  -e POSTGRES_PASSWORD=smoke docker.io/library/postgres:17-alpine >/dev/null

echo "==> Build des images migrate, web et bot"
docker build --target migrate -t "$img_migrate" .
docker build --target web -t "$img_web" .
docker build --target bot -t "$img_bot" .

echo "==> Attente de Postgres"
for _ in $(seq 1 60); do
  if docker exec "$pg" pg_isready -U postgres -h 127.0.0.1 >/dev/null 2>&1; then ready=1; break; fi
  sleep 1
done
[ "${ready:-0}" = 1 ] || { echo "Postgres n'est pas prêt" >&2; docker logs "$pg" >&2; exit 1; }
# Le serveur redémarre une fois à l'init de l'image : on revalide après un court délai.
sleep 2
docker exec "$pg" pg_isready -U postgres -h 127.0.0.1 >/dev/null

echo "==> Migration"
docker run --rm --network "$network" -e DATABASE_URL="$url" "$img_migrate"

# `/` exige l'organisation de DISCORD_GUILD_ID.
docker exec "$pg" psql -U postgres -qc "insert into organizations (discord_guild_id, name) values ('1', 'Smoke')"

echo "==> Démarrage de web"
docker run -d --name "$web" --network "$network" \
  -e DATABASE_URL="$url" -e SESSION_SECRET=smoke-session-secret \
  -e DISCORD_CLIENT_ID=1 -e DISCORD_CLIENT_SECRET=smoke \
  -e DISCORD_REDIRECT_URI=http://localhost:3000/auth/discord/callback -e DISCORD_GUILD_ID=1 \
  "$img_web" >/dev/null

# Le HEALTHCHECK (`splat-web healthcheck`) couvre /healthz.
status=
for _ in $(seq 1 60); do
  status=$(docker inspect -f '{{.State.Health.Status}}' "$web")
  [ "$status" = healthy ] && break
  [ "$(docker inspect -f '{{.State.Running}}' "$web")" = true ] || break
  sleep 1
done
[ "$status" = healthy ] || { echo "HEALTHCHECK : $status" >&2; docker logs "$web" >&2; exit 1; }

echo "==> GET /"
code=$(docker run --rm --network "$network" --entrypoint bash "$img_web" \
  -c "exec 3<>/dev/tcp/$web/3000 && printf 'GET / HTTP/1.0\r\nHost: x\r\n\r\n' >&3 && head -n1 <&3" 2>&1 || true)
case "$code" in *" 200 "*) ;; *) echo "GET / : $code" >&2; docker logs "$web" >&2; exit 1 ;; esac

echo "==> Vérifications des images"
for img in "$img_web" "$img_bot"; do
  [ "$(docker run --rm --entrypoint id "$img" -u)" != 0 ] || { echo "$img tourne en root" >&2; exit 1; }
  if docker run --rm --entrypoint sh "$img" -c 'command -v curl || command -v wget || command -v cargo'; then
    echo "$img contient un outil interdit" >&2; exit 1
  fi
done
docker run --rm --entrypoint sh "$img_bot" -c 'test -x /usr/local/bin/splat-bot && test -x /usr/local/bin/register-commands'

echo "OK : web healthy, / répond 200, images web et bot conformes."

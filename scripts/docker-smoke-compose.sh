#!/usr/bin/env bash
# Test de docker-compose.prod.yml (#35) et de sa surcharge de recette (#95) : syntaxe, profils, isolation réseau, et
# pile sans profil (postgres + migrate + web) jusqu'à `web` healthy. Valeurs factices, aucun secret, aucune image poussée.
set -euo pipefail

cd "$(dirname "$0")/.."

suffix="$$-$RANDOM"
# Projet jetable : ne touche jamais au projet `league` réel ni à une autre pile.
project="league-smoke-$suffix"
# `localhost/` : nom local identique sous Docker et Podman, jamais tiré d'un registre.
prefix="localhost/splat-league-smoke-$suffix"
commit=smoke
envfile=$(mktemp)
unset COMPOSE_PROFILES

compose() { docker compose -f docker-compose.prod.yml -p "$project" --env-file "$envfile" "$@"; }

cleanup() {
  compose --profile live --profile tools down -v --remove-orphans >/dev/null 2>&1 || true
  docker rmi -f "$prefix-migrate:$commit" "$prefix-web:$commit" >/dev/null 2>&1 || true
  rm -f "$envfile"
}
trap cleanup EXIT

echo "==> Syntaxe (modèle .env.prod.example)"
docker compose -f docker-compose.prod.yml --env-file .env.prod.example config -q

echo "==> Surcharge de recette (#95) : projet distinct, ports sur la boucle locale, ni caddy ni bot sans le nommer"
docker compose -f docker-compose.prod.yml -f docker-compose.recette.yml --env-file .env.recette.example config --format json | jq -e '
  .name == "league-recette"
  and ([.services[] | select(.ports) | .ports[] | .host_ip] | unique) == ["127.0.0.1"]
  and (.services | has("caddy") or has("bot") | not)
' >/dev/null || { echo "Surcharge de recette inattendue" >&2; exit 1; }

cat > "$envfile" <<EOF
IMAGE_PREFIX=$prefix
APP_COMMIT=$commit
POSTGRES_USER=smoke
POSTGRES_DB=smoke
POSTGRES_PASSWORD=smoke
SESSION_SECRET=smoke-session-secret
DISCORD_CLIENT_ID=1
DISCORD_CLIENT_SECRET=smoke
DISCORD_REDIRECT_URI=http://localhost:3000/auth/discord/callback
DISCORD_GUILD_ID=1
BACKUP_HOST_PATH=/nonexistent
DISCORD_TOKEN=smoke
SITE_DOMAIN=example.test
LEGACY_API_DOMAIN=api.example.test
MONITORING_DOMAIN=status.example.test
ACME_EMAIL=admin@example.test
EOF

echo "==> Profils"
services() { compose config --services | sort | tr '\n' ' '; }
[ "$(services)" = "backup postgres web " ] || { echo "Sans profil : $(services)" >&2; exit 1; }
live=$(COMPOSE_PROFILES=live compose config --services | sort | tr '\n' ' ')
[ "$live" = "backup beszel beszel-agent bot caddy postgres uptime-kuma web " ] || { echo "Profil live : $live" >&2; exit 1; }

echo "==> Structure"
compose --profile live --profile tools config --format json | jq -e '
  (.services.postgres.networks | keys) == ["data"]
  and .networks.data.internal == true
  and ([.services[] | .volumes[]? | select(.source == "/var/run/docker.sock")] | length) == 0
  and ([.services[] | select(.build or .container_name)] | length) == 0
  and ([.services[] | select(.ports) | .ports[] | "\(.host_ip // "")"] | sort) == ["", "", "", "127.0.0.1", "127.0.0.1"]
' >/dev/null || { echo "Structure inattendue (réseau de postgres, socket Docker, build, container_name ou ports)" >&2; exit 1; }

echo "==> Build des images migrate et web"
docker build --target migrate -t "$prefix-migrate:$commit" .
docker build --target web -t "$prefix-web:$commit" .

echo "==> Migration (démarre postgres)"
compose run --rm migrate

echo "==> Démarrage de web (--wait : échoue si web n'est pas healthy)"
compose up -d --wait --wait-timeout 120 web || { compose logs >&2; exit 1; }

echo "==> Isolation : postgres injoignable depuis edge"
pg_ip=$(docker inspect -f "{{(index .NetworkSettings.Networks \"${project}_data\").IPAddress}}" "$(compose ps -q postgres)")
probe() { # probe <réseau> <hôte> : 0 si le port 5432 répond
  docker run --rm --network "${project}_$1" --entrypoint bash "$prefix-web:$commit" \
    -c "timeout 5 bash -c 'exec 3<>/dev/tcp/$2/5432'" >/dev/null 2>&1
}
probe data "$pg_ip" || { echo "Témoin : postgres injoignable depuis data" >&2; exit 1; }
if probe edge "$pg_ip" || probe edge postgres; then
  echo "postgres est joignable depuis edge" >&2; exit 1
fi

echo "OK : syntaxe, profils, structure, web healthy, postgres isolé de edge."
